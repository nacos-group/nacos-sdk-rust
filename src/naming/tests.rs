use super::*;
use crate::api::error::Error;
use crate::api::plugin::NoopAuthPlugin;
use crate::common::remote::grpc::connection::{AvailabilityPolicy, MockConnection};

#[test]
fn test_request_type_request_code() {
    // Naming `RequestType` through the glob re-export must be unambiguous.
    // Before the fix this name existed in two files, so referring to it here
    // failed to compile with E0659.
    assert_eq!(
        RequestType::Register.request_code(),
        "registerInstance".to_string()
    );
    assert_eq!(
        RequestType::Deregister.request_code(),
        "deregisterInstance".to_string()
    );
}

#[test]
fn test_instance_request_wire_format() {
    // The Nacos server dispatches on the serialized body. Pin the exact JSON
    // shape so a refactor of the request definitions cannot silently change
    // it. The whole object is compared, so an added, removed or renamed field
    // fails the test.
    let instance = ServiceInstance {
        ip: "127.0.0.1".to_string(),
        port: 8080,
        ..Default::default()
    };

    let ephemeral = InstanceRequest::register(
        instance.clone(),
        Some("svc".to_string()),
        Some("ns".to_string()),
        Some("grp".to_string()),
    );
    let json = serde_json::to_value(&ephemeral).expect("request should serialize");

    // `requestId` is generated per request, so it cannot be compared
    // literally; assert it is a non-empty string rather than merely present
    // (the key is always serialized, even when the value is null).
    let request_id = json
        .get("requestId")
        .and_then(|v| v.as_str())
        .expect("requestId should be a string");
    assert!(!request_id.is_empty(), "requestId should not be empty");

    // `requestId` is generated per request, so it is checked separately and
    // the rest of the object is compared exactly. Comparing the whole object
    // means an added, removed or renamed field fails this test.
    let mut object = json
        .as_object()
        .expect("request should serialize to an object")
        .clone();
    object.remove("requestId");

    // Parsed from a literal rather than built with `json!`: the macro expands
    // to `to_value(..).unwrap()` for non-boolean values, and `unwrap` is
    // disallowed by this crate's clippy configuration.
    let expected: serde_json::Value = serde_json::from_str(
        r#"{
            "type": "registerInstance",
            "namespace": "ns",
            "serviceName": "svc",
            "groupName": "grp",
            "headers": {},
            "instance": {
                "instanceId": null,
                "ip": "127.0.0.1",
                "port": 8080,
                "weight": 1.0,
                "healthy": true,
                "enabled": true,
                "ephemeral": true,
                "clusterName": "DEFAULT",
                "serviceName": null,
                "metadata": {}
            }
        }"#,
    )
    .expect("expected JSON should parse");
    assert_eq!(serde_json::Value::Object(object), expected);

    let persistent = PersistentInstanceRequest::deregister(
        instance,
        Some("svc".to_string()),
        Some("ns".to_string()),
        Some("grp".to_string()),
    );
    let json = serde_json::to_value(&persistent).expect("request should serialize");
    assert_eq!(
        json.get("type").and_then(|v| v.as_str()),
        Some("deregisterInstance")
    );
    assert_eq!(json.get("namespace").and_then(|v| v.as_str()), Some("ns"));
    assert!(
        json.get("requestId")
            .and_then(|v| v.as_str())
            .map(|id| !id.is_empty())
            .unwrap_or(false),
        "requestId should be a non-empty string"
    );
}

#[test]
fn test_instance_request_identity() {
    // The identity is what the server routes on; it must stay distinct.
    use crate::common::remote::grpc::message::GrpcMessageData;
    assert_ne!(
        InstanceRequest::identity(),
        PersistentInstanceRequest::identity()
    );
    assert_eq!(InstanceRequest::identity(), "InstanceRequest");
    assert_eq!(
        PersistentInstanceRequest::identity(),
        "PersistentInstanceRequest"
    );
}

#[test]
fn test_filter_instances_by_clusters() {
    // The Java client subscribes with an empty cluster list (Constants.NULL)
    // and filters the returned instances in memory, so the cache always holds
    // the full instance set. This mirrors NamingSelectorFactory's cluster
    // selector: an instance matches when its clusterName is in the requested
    // set.
    let instances = vec![
        ServiceInstance {
            ip: "10.0.0.1".to_string(),
            port: 8080,
            cluster_name: Some("c1".to_string()),
            ..Default::default()
        },
        ServiceInstance {
            ip: "10.0.0.2".to_string(),
            port: 8080,
            cluster_name: Some("c2".to_string()),
            ..Default::default()
        },
        ServiceInstance {
            ip: "10.0.0.3".to_string(),
            port: 8080,
            cluster_name: Some("DEFAULT".to_string()),
            ..Default::default()
        },
    ];

    // No cluster requested keeps every instance.
    let all = filter_instances_by_clusters(&instances, &[]);
    assert_eq!(all.len(), 3);

    // A single requested cluster keeps only that cluster.
    let c1 = filter_instances_by_clusters(&instances, &["c1".to_string()]);
    assert_eq!(c1.len(), 1);
    assert_eq!(c1[0].ip, "10.0.0.1");

    // Several requested clusters keep the union.
    let c1_c2 = filter_instances_by_clusters(&instances, &["c1".to_string(), "c2".to_string()]);
    assert_eq!(c1_c2.len(), 2);

    // An unknown cluster matches nothing.
    let unknown = filter_instances_by_clusters(&instances, &["nope".to_string()]);
    assert!(unknown.is_empty());
}

#[test]
fn test_filter_instances_by_clusters_without_cluster_name() {
    // The Java selector compares the raw cluster name, so an instance that
    // has none matches no cluster at all — not even the default one.
    let instances = vec![ServiceInstance {
        ip: "10.0.0.1".to_string(),
        port: 8080,
        cluster_name: None,
        ..Default::default()
    }];

    let default = filter_instances_by_clusters(
        &instances,
        &[crate::api::naming::DEFAULT_CLUSTER_NAME.to_string()],
    );
    assert!(default.is_empty());

    let other = filter_instances_by_clusters(&instances, &["c1".to_string()]);
    assert!(other.is_empty());

    // An unscoped query still returns it.
    let all = filter_instances_by_clusters(&instances, &[]);
    assert_eq!(all.len(), 1);
}

#[test]
fn test_is_selectable_boundaries() {
    let mut instance = ServiceInstance {
        ip: "127.0.0.1".to_string(),
        ..Default::default()
    };
    assert!(is_selectable(&instance, true));
    assert!(!is_selectable(&instance, false));

    instance.healthy = false;
    assert!(!is_selectable(&instance, true));
    assert!(is_selectable(&instance, false));

    instance.healthy = true;
    instance.enabled = false;
    assert!(!is_selectable(&instance, true));

    instance.enabled = true;
    instance.weight = 0.0;
    assert!(!is_selectable(&instance, true));

    instance.weight = -1.0;
    assert!(!is_selectable(&instance, true));

    instance.weight = f64::NAN;
    assert!(!is_selectable(&instance, true));

    instance.weight = f64::INFINITY;
    assert!(is_selectable(&instance, true));
}

async fn test_naming_service(
    connection: MockConnection,
    cached: Option<ServiceInfo>,
) -> NacosNamingService {
    let cache = Arc::new(CacheBuilder::naming("ns".to_string()).build().await);
    if let Some(service_info) = cached {
        cache.insert(
            ServiceInfo::get_key_without_clusters("svc", "group"),
            service_info,
        );
    }

    let grpc_client = Arc::new(NacosGrpcClient::new_for_test(
        "test".to_string(),
        Arc::new(connection),
        Arc::new(NoopAuthPlugin::default()),
    ));
    let redo_task_executor = Arc::new(RedoTaskExecutor::new("test".to_string()));
    let (observer, emitter) =
        observable::service_info_observable::create("test".to_string(), cache.clone(), false);
    let service_info_updater = ServiceInfoUpdater::new(emitter, cache.clone(), grpc_client.clone());

    NacosNamingService {
        remote_client: grpc_client,
        namespace: "ns".to_string(),
        redo_task_executor,
        service_info_updater,
        client_id: "test".to_string(),
        naming_cache: cache,
        observer,
    }
}

fn unavailable_connection() -> MockConnection {
    let mut connection = MockConnection::new();
    connection
        .expect_send_request()
        .withf(
            |_: &crate::nacos_proto::v2::Payload, policy: &AvailabilityPolicy| {
                *policy == AvailabilityPolicy::FailFast
            },
        )
        .returning(|_, _| Err(Error::ConnectionUnavailable));
    connection
}

fn cached_service_info() -> (Arc<Vec<ServiceInstance>>, ServiceInfo) {
    let hosts = Arc::new(vec![ServiceInstance {
        ip: "10.0.0.1".to_string(),
        port: 8080,
        ..Default::default()
    }]);
    let service_info = ServiceInfo {
        name: "svc".to_string(),
        group_name: "group".to_string(),
        hosts: Some(hosts.clone()),
        ..Default::default()
    };
    (hosts, service_info)
}

#[tokio::test(start_paused = true)]
async fn test_subscribe_fail_fast_returns_cached_hosts() {
    let (hosts, cached) = cached_service_info();
    let service = test_naming_service(unavailable_connection(), Some(cached)).await;

    let result = service
        .ensure_subscribed("svc".to_string(), Some("group".to_string()))
        .await
        .expect("cached hosts should be returned");

    assert_eq!(result, hosts);
    service
        .service_info_updater
        .stop_update("svc".to_string(), "group".to_string())
        .await;
}

#[tokio::test(start_paused = true)]
async fn test_subscribe_fail_fast_returns_error_without_cache() {
    let service = test_naming_service(unavailable_connection(), None).await;

    let error = service
        .ensure_subscribed("svc".to_string(), Some("group".to_string()))
        .await
        .expect_err("missing cache should preserve the send error");

    assert!(matches!(error, Error::ConnectionUnavailable));
    service
        .service_info_updater
        .stop_update("svc".to_string(), "group".to_string())
        .await;
}

#[tokio::test(start_paused = true)]
async fn test_get_all_instances_returns_error_without_cache_when_unavailable() {
    let service = test_naming_service(unavailable_connection(), None).await;

    let error = service
        .get_all_instances("svc".to_string(), Some("group".to_string()), vec![], true)
        .await
        .expect_err("an unavailable connection without cache must not become an empty list");

    assert!(matches!(error, Error::ConnectionUnavailable));
    service
        .service_info_updater
        .stop_update("svc".to_string(), "group".to_string())
        .await;
}

#[tokio::test(start_paused = true)]
async fn test_get_all_instances_returns_cached_hosts_when_unavailable() {
    let (hosts, cached) = cached_service_info();
    let service = test_naming_service(unavailable_connection(), Some(cached)).await;

    let result = service
        .get_all_instances("svc".to_string(), Some("group".to_string()), vec![], true)
        .await
        .expect("cached hosts should be returned while the connection is unavailable");

    assert_eq!(result, hosts);
    service
        .service_info_updater
        .stop_update("svc".to_string(), "group".to_string())
        .await;
}

#[tokio::test(start_paused = true)]
async fn test_get_all_instances_returns_empty_on_successful_missing_hosts() {
    let mut connection = MockConnection::new();
    connection
        .expect_send_request()
        .withf(
            |_: &crate::nacos_proto::v2::Payload, policy: &AvailabilityPolicy| {
                *policy == AvailabilityPolicy::FailFast
            },
        )
        .returning(|_, _| {
            let mut response = SubscribeServiceResponse::ok();
            response.service_info.hosts = None;
            crate::common::remote::grpc::message::GrpcMessageBuilder::new(response)
                .build()
                .into_payload()
        });
    let service = test_naming_service(connection, None).await;

    let result = service
        .get_all_instances("svc".to_string(), Some("group".to_string()), vec![], true)
        .await
        .expect("a successful response without hosts should remain an empty list");

    assert!(result.is_empty());
    service
        .service_info_updater
        .stop_update("svc".to_string(), "group".to_string())
        .await;
}

#[tokio::test(start_paused = true)]
async fn test_get_all_instances_returns_cached_empty_snapshot_when_unavailable() {
    let cached = ServiceInfo {
        name: "svc".to_string(),
        group_name: "group".to_string(),
        hosts: Some(Arc::new(vec![])),
        ..Default::default()
    };
    let service = test_naming_service(unavailable_connection(), Some(cached)).await;

    let result = service
        .get_all_instances("svc".to_string(), Some("group".to_string()), vec![], true)
        .await
        .expect("a cached empty snapshot should be returned while the connection is unavailable");

    assert!(result.is_empty());
    service
        .service_info_updater
        .stop_update("svc".to_string(), "group".to_string())
        .await;
}

#[tokio::test(start_paused = true)]
async fn test_get_all_instances_rejects_unusable_cached_snapshot_when_unavailable() {
    let cached = ServiceInfo {
        name: "svc".to_string(),
        group_name: "group".to_string(),
        hosts: None,
        ..Default::default()
    };
    let service = test_naming_service(unavailable_connection(), Some(cached)).await;

    let error = service
        .get_all_instances("svc".to_string(), Some("group".to_string()), vec![], true)
        .await
        .expect_err("a cached snapshot without hosts must not become an empty list");

    assert!(matches!(error, Error::ConnectionUnavailable));
    service
        .service_info_updater
        .stop_update("svc".to_string(), "group".to_string())
        .await;
}

#[tokio::test]
async fn test_cached_subscribe_background_request_fails_fast() {
    use std::time::Duration;

    let (hosts, cached) = cached_service_info();
    let (policy_tx, mut policy_rx) = tokio::sync::mpsc::channel(2);
    let mut connection = MockConnection::new();
    connection
        .expect_send_request()
        .times(2)
        .returning(move |_, policy| {
            policy_tx
                .try_send(policy)
                .expect("subscribe policies should fit in the test channel");
            Err(Error::ConnectionUnavailable)
        });
    let service = test_naming_service(connection, Some(cached)).await;

    service
        .ensure_subscribed("svc".to_string(), Some("group".to_string()))
        .await
        .expect("initial subscribe should fall back to cache");
    assert_eq!(policy_rx.recv().await, Some(AvailabilityPolicy::FailFast));

    let result = service
        .ensure_subscribed("svc".to_string(), Some("group".to_string()))
        .await
        .expect("already-subscribed call should return cached hosts");
    assert_eq!(result, hosts);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), policy_rx.recv())
            .await
            .expect("background subscribe should run without waiting for readiness"),
        Some(AvailabilityPolicy::FailFast)
    );

    service
        .service_info_updater
        .stop_update("svc".to_string(), "group".to_string())
        .await;
}

#[tokio::test(start_paused = true)]
async fn test_subscribe_response_error_is_not_hidden_by_cache() {
    let (_, cached) = cached_service_info();
    let mut connection = MockConnection::new();
    connection
        .expect_send_request()
        .withf(
            |_: &crate::nacos_proto::v2::Payload, policy: &AvailabilityPolicy| {
                *policy == AvailabilityPolicy::FailFast
            },
        )
        .returning(|_, _| {
            let response = SubscribeServiceResponse::fail();
            crate::common::remote::grpc::message::GrpcMessageBuilder::new(response)
                .build()
                .into_payload()
        });
    let service = test_naming_service(connection, Some(cached)).await;

    let error = service
        .ensure_subscribed("svc".to_string(), Some("group".to_string()))
        .await
        .expect_err("server response errors must propagate");

    assert!(matches!(error, Error::ErrResponse(_, 500, _, _)));
    service
        .service_info_updater
        .stop_update("svc".to_string(), "group".to_string())
        .await;
}
