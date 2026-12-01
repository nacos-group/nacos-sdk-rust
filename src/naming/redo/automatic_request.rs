use std::sync::Arc;
use tracing::{Instrument, debug, error, instrument};

use crate::api::error::Result;
use crate::common::error::handle_response;
use crate::common::remote::generate_request_id;
use crate::common::remote::grpc::NacosGrpcClient;
use crate::common::remote::grpc::message::{GrpcMessageData, GrpcResponseMessage};
use crate::naming::message::request::*;
use crate::naming::message::response::*;
use crate::naming::redo::AutomaticRequest;
use crate::naming::redo::CallBack;

/// A response with a non-success result code is a failed redo step.
///
/// The server reports business failures in the response body, so only checking
/// the transport result would freeze the task as if the operation had
/// succeeded, and the instance or subscription would silently never be
/// applied.
fn classify_response<T: GrpcResponseMessage>(result: Result<T>) -> Result<()> {
    result.and_then(|response| handle_response(&response))
}

/// Macro to implement `AutomaticRequest` trait for redo tasks.
/// Reduces boilerplate code for request types that need automatic retry on connection failure.
// #[macro_export]
macro_rules! impl_automatic_request {
    ($request:ty, $response:ty) => {
        #[async_trait::async_trait]
        impl AutomaticRequest for $request {
            #[instrument(skip_all)]
            async fn run(&self, grpc_client: Arc<NacosGrpcClient>, call_back: CallBack) {
                let mut req = self.clone();
                req.request_id = Some(generate_request_id());
                debug!("automatically execute {}. {:?}", stringify!($request), req);
                let ret = classify_response(
                    grpc_client
                        .send_request::<$request, $response>(req)
                        .in_current_span()
                        .await,
                );
                match ret {
                    Ok(()) => call_back(Ok(())),
                    Err(e) => {
                        error!(
                            "automatically execute {} occur an error. {:?}",
                            stringify!($request),
                            e
                        );
                        call_back(Err(e));
                    }
                }
            }

            fn task_key(&self) -> String {
                let namespace = self.namespace.as_deref().unwrap_or("");
                let service_name = self.service_name.as_deref().unwrap_or("");
                let group_name = self.group_name.as_deref().unwrap_or("");
                crate::naming::redo::redo_task_key(
                    namespace,
                    group_name,
                    service_name,
                    <$request>::identity(),
                )
            }
        }
    };
}

impl_automatic_request!(InstanceRequest, InstanceResponse);

impl_automatic_request!(BatchInstanceRequest, BatchInstanceResponse);

impl_automatic_request!(PersistentInstanceRequest, InstanceResponse);

impl_automatic_request!(SubscribeServiceRequest, SubscribeServiceResponse);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::error::Error;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, Serialize, Deserialize)]
    struct MockResponse {
        result_code: i32,
        error_code: i32,
        message: Option<String>,
    }

    impl GrpcMessageData for MockResponse {
        fn identity() -> &'static str {
            "MockResponse"
        }
    }

    impl GrpcResponseMessage for MockResponse {
        fn request_id(&self) -> Option<&String> {
            None
        }

        fn result_code(&self) -> i32 {
            self.result_code
        }

        fn error_code(&self) -> i32 {
            self.error_code
        }

        fn message(&self) -> Option<&String> {
            self.message.as_ref()
        }

        fn is_success(&self) -> bool {
            self.result_code == 200
        }
    }

    fn response(result_code: i32, error_code: i32, message: Option<&str>) -> MockResponse {
        MockResponse {
            result_code,
            error_code,
            message: message.map(str::to_string),
        }
    }

    #[test]
    fn test_success_response_completes_the_redo_step() {
        assert!(classify_response(Ok(response(200, 0, None))).is_ok());
    }

    #[test]
    fn test_server_side_failure_is_a_failed_redo_step() {
        let result = classify_response(Ok(response(500, 400, Some("denied"))));
        assert!(
            matches!(
                result,
                Err(Error::ErrResponse(_, 500, 400, Some(message))) if message == "denied"
            ),
            "a non-success response must not be reported as success"
        );
    }

    #[test]
    fn test_transport_failure_is_forwarded_unchanged() {
        let result = classify_response::<MockResponse>(Err(Error::ConnectionUnavailable));
        assert!(matches!(result, Err(Error::ConnectionUnavailable)));
    }
}
