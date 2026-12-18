use std::fmt::Debug;
use std::{collections::HashMap, sync::Arc};

use crate::api::plugin;
use crate::{api::error::Result, naming::NacosNamingService};
use serde::{Deserialize, Serialize};

use super::props::ClientProps;

pub(crate) const DEFAULT_CLUSTER_NAME: &str = "DEFAULT";

/// ServiceInstance for api.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceInstance {
    pub instance_id: Option<String>,

    pub ip: String,

    pub port: i32,

    pub weight: f64,

    pub healthy: bool,

    pub enabled: bool,

    pub ephemeral: bool,

    pub cluster_name: Option<String>,

    pub service_name: Option<String>,

    pub metadata: HashMap<String, String>,
}

impl ServiceInstance {
    pub fn instance_id(&self) -> Option<&str> {
        self.instance_id.as_deref()
    }

    pub fn ip(&self) -> &str {
        &self.ip
    }

    pub fn port(&self) -> i32 {
        self.port
    }

    pub fn weight(&self) -> f64 {
        self.weight
    }

    pub fn healthy(&self) -> bool {
        self.healthy
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn ephemeral(&self) -> bool {
        self.ephemeral
    }

    pub fn cluster_name(&self) -> Option<&str> {
        self.cluster_name.as_deref()
    }

    pub fn service_name(&self) -> Option<&str> {
        self.service_name.as_deref()
    }

    pub fn metadata(&self) -> &HashMap<String, String> {
        &self.metadata
    }

    pub fn ip_and_port(&self) -> String {
        format!("{}:{}", self.ip, self.port)
    }

    pub fn is_same_instance(&self, other: &ServiceInstance) -> bool {
        self == other
    }
}

impl Default for ServiceInstance {
    fn default() -> Self {
        Self {
            instance_id: Default::default(),
            ip: Default::default(),
            port: Default::default(),
            weight: 1.0,
            healthy: true,
            enabled: true,
            ephemeral: true,
            cluster_name: Some(DEFAULT_CLUSTER_NAME.to_owned()),
            service_name: Default::default(),
            metadata: Default::default(),
        }
    }
}

/// NamingChangeEvent when Instance change.
#[derive(Clone, Debug)]
pub struct NamingChangeEvent {
    pub service_name: String,
    pub group_name: String,
    pub clusters: String,
    /// Shared snapshot of the service instances.
    pub instances: Option<Arc<Vec<ServiceInstance>>>,
}

pub trait InstanceChooser {
    fn choose(self) -> Option<ServiceInstance>;
}

/// The NamingEventListener receive an event of [`NamingChangeEvent`].
///
/// Callbacks run on Tokio's blocking pool and may execute concurrently; keep
/// them short and do not assume cross-listener ordering.
pub trait NamingEventListener: Send + Sync + 'static {
    fn event(&self, event: Arc<NamingChangeEvent>);
}

/// Api [`NamingService`].
///
/// # Examples
///
/// ```no_run
/// # async fn run() -> nacos_sdk::api::error::Result<()> {
/// let naming_service = nacos_sdk::api::naming::NamingServiceBuilder::new(
///       nacos_sdk::api::props::ClientProps::new()
///          .server_addr("127.0.0.1:8848")
///          // The default namespace is "public"; it is recommended to customize it with clear meaning.
///          .namespace("public")
///          .app_name("todo-your-app-name"),
///  )
///  .build()
///  .await?;
/// # Ok(())
/// # }
/// ```
#[doc(alias("naming", "sdk", "api"))]
#[derive(Clone, Debug)]
pub struct NamingService {
    inner: Arc<NacosNamingService>,
}

impl NamingService {
    pub async fn register_instance(
        &self,
        service_name: impl Into<String>,
        group_name: Option<String>,
        service_instance: ServiceInstance,
    ) -> Result<()> {
        let service_name = crate::common::util::check_not_blank(service_name, "service_name")?;
        self.inner
            .register_instance(service_name, group_name, service_instance)
            .await
    }

    pub async fn deregister_instance(
        &self,
        service_name: impl Into<String>,
        group_name: Option<String>,
        service_instance: ServiceInstance,
    ) -> Result<()> {
        let service_name = crate::common::util::check_not_blank(service_name, "service_name")?;
        self.inner
            .deregister_instance(service_name, group_name, service_instance)
            .await
    }

    pub async fn batch_register_instance(
        &self,
        service_name: impl Into<String>,
        group_name: Option<String>,
        service_instances: Vec<ServiceInstance>,
    ) -> Result<()> {
        let service_name = crate::common::util::check_not_blank(service_name, "service_name")?;
        self.inner
            .batch_register_instance(service_name, group_name, service_instances)
            .await
    }

    /// Returns a shared snapshot of the instances; cloning the returned [`Arc`] is cheap.
    ///
    /// With `subscribe = true`, an active subscription's cached snapshot is
    /// used immediately. During initial subscription, a cached snapshot is
    /// used if the server request fails; if no cached snapshot exists, the
    /// original subscription error is returned (for example,
    /// [`crate::api::error::Error::ConnectionUnavailable`] when the connection
    /// is not ready) instead of becoming an empty list.
    pub async fn get_all_instances(
        &self,
        service_name: impl Into<String>,
        group_name: Option<String>,
        clusters: Vec<String>,
        subscribe: bool,
    ) -> Result<Arc<Vec<ServiceInstance>>> {
        let service_name = crate::common::util::check_not_blank(service_name, "service_name")?;
        self.inner
            .get_all_instances(service_name, group_name, clusters, subscribe)
            .await
    }

    /// Returns a shared snapshot of the matching instances; cloning the returned [`Arc`] is cheap.
    ///
    /// With `subscribe = true`, an active subscription's cached snapshot is
    /// used immediately. During initial subscription, a cached snapshot is
    /// used if the server request fails; if no cached snapshot exists, the
    /// original subscription error is returned (for example,
    /// [`crate::api::error::Error::ConnectionUnavailable`] when the connection
    /// is not ready) instead of becoming an empty list.
    pub async fn select_instances(
        &self,
        service_name: impl Into<String>,
        group_name: Option<String>,
        clusters: Vec<String>,
        subscribe: bool,
        healthy: bool,
    ) -> Result<Arc<Vec<ServiceInstance>>> {
        let service_name = crate::common::util::check_not_blank(service_name, "service_name")?;
        self.inner
            .select_instances(service_name, group_name, clusters, subscribe, healthy)
            .await
    }

    /// Returns the chosen instance behind an [`Arc`]; cloning it is cheap.
    ///
    /// With `subscribe = true`, an active subscription's cached snapshot is
    /// used immediately. During initial subscription, a cached snapshot is
    /// used if the server request fails; if no cached snapshot exists, the
    /// original subscription error is returned (for example,
    /// [`crate::api::error::Error::ConnectionUnavailable`] when the connection
    /// is not ready) instead of becoming an empty list.
    pub async fn select_one_healthy_instance(
        &self,
        service_name: impl Into<String>,
        group_name: Option<String>,
        clusters: Vec<String>,
        subscribe: bool,
    ) -> Result<Arc<ServiceInstance>> {
        let service_name = crate::common::util::check_not_blank(service_name, "service_name")?;
        self.inner
            .select_one_healthy_instance(service_name, group_name, clusters, subscribe)
            .await
    }

    pub async fn get_service_list(
        &self,
        page_no: i32,
        page_size: i32,
        group_name: Option<String>,
    ) -> Result<(Vec<String>, i32)> {
        self.inner
            .get_service_list(page_no, page_size, group_name)
            .await
    }

    pub async fn subscribe(
        &self,
        service_name: impl Into<String>,
        group_name: Option<String>,
        clusters: Vec<String>,
        event_listener: Arc<dyn NamingEventListener>,
    ) -> Result<()> {
        let service_name = crate::common::util::check_not_blank(service_name, "service_name")?;
        self.inner
            .subscribe(service_name, group_name, clusters, event_listener)
            .await
    }

    /// Unsubscribe the listener from the service.
    ///
    /// The listener is matched by identity, so `clusters` is not used to find
    /// it — it only narrows what the listener receives while it is subscribed.
    pub async fn unsubscribe(
        &self,
        service_name: impl Into<String>,
        group_name: Option<String>,
        clusters: Vec<String>,
        event_listener: Arc<dyn NamingEventListener>,
    ) -> Result<()> {
        let service_name = crate::common::util::check_not_blank(service_name, "service_name")?;
        self.inner
            .unsubscribe(service_name, group_name, clusters, event_listener)
            .await
    }
}

/// Builder of api [`NamingService`].
///
/// # Examples
///
/// ```no_run
/// # async fn run() -> nacos_sdk::api::error::Result<()> {
/// let naming_service = nacos_sdk::api::naming::NamingServiceBuilder::new(
///       nacos_sdk::api::props::ClientProps::new()
///          .server_addr("127.0.0.1:8848")
///          // The default namespace is "public"; it is recommended to customize it with clear meaning.
///          .namespace("public")
///          .app_name("todo-your-app-name"),
///  )
///  .build()
///  .await?;
/// # Ok(())
/// # }
/// ```
#[doc(alias("naming", "builder"))]
pub struct NamingServiceBuilder {
    client_props: ClientProps,
    auth_plugin: Option<Arc<dyn plugin::AuthPlugin>>,
}

impl NamingServiceBuilder {
    pub fn new(client_props: ClientProps) -> Self {
        NamingServiceBuilder {
            client_props,
            auth_plugin: None,
        }
    }

    #[cfg(feature = "auth-by-http")]
    pub fn enable_auth_plugin_http(self) -> Self {
        self.with_auth_plugin(Arc::new(plugin::HttpLoginAuthPlugin::default()))
    }

    #[cfg(feature = "auth-by-aliyun")]
    pub fn enable_auth_plugin_aliyun(self) -> Self {
        self.with_auth_plugin(Arc::new(plugin::AliyunRamAuthPlugin::default()))
    }

    /// Set [`plugin::AuthPlugin`]
    pub fn with_auth_plugin(mut self, auth_plugin: Arc<dyn plugin::AuthPlugin>) -> Self {
        self.auth_plugin = Some(auth_plugin);
        self
    }

    pub async fn build(self) -> Result<NamingService> {
        #[cfg(feature = "tracing-log")]
        crate::common::log::init_default();

        let auth_plugin = match self.auth_plugin {
            None => Arc::new(plugin::NoopAuthPlugin::default()),
            Some(plugin) => plugin,
        };
        let inner = NacosNamingService::new(self.client_props, auth_plugin).await?;
        let inner = Arc::new(inner);
        Ok(NamingService { inner })
    }
}

impl Default for NamingServiceBuilder {
    fn default() -> Self {
        Self::new(ClientProps::new())
    }
}

#[cfg(test)]
mod tests {
    use super::ServiceInstance;

    #[test]
    fn test_service_instance_accessors_return_str() {
        let instance = ServiceInstance {
            instance_id: Some("id".to_string()),
            cluster_name: Some("cluster".to_string()),
            service_name: Some("service".to_string()),
            ..Default::default()
        };
        let instance_id: Option<&str> = instance.instance_id();
        let cluster_name: Option<&str> = instance.cluster_name();
        let service_name: Option<&str> = instance.service_name();
        assert_eq!(instance_id, Some("id"));
        assert_eq!(cluster_name, Some("cluster"));
        assert_eq!(service_name, Some("service"));
    }

    #[test]
    fn test_service_instance_boundaries() {
        let instance = ServiceInstance {
            ip: "127.0.0.1".to_string(),
            port: 8848,
            ..Default::default()
        };
        assert_eq!(instance.ip_and_port(), "127.0.0.1:8848");
        assert_eq!(ServiceInstance::default().instance_id(), None);
        assert!(instance.is_same_instance(&instance.clone()));

        let mut changed = instance.clone();
        changed.metadata.insert("k".to_string(), "v".to_string());
        assert!(!instance.is_same_instance(&changed));

        let mut changed = instance.clone();
        changed.port = 8849;
        assert!(!instance.is_same_instance(&changed));
    }
}
