//! Loopback HTTP/WS Cordis plugin. JSON-RPC `dock.1` over Origin pairing.
//!
//! Named service `"gateway"` (`GatewayRef`). Plugin mounts idle; HTTP starts
//! on `start_listen` (`gateway_bind` for tests). Dispose stops the server.
//! Call sites live-look spine services — do not capture `Arc<Sessions>` in
//! the HTTP lifetime.
//!
//! `gateway_serve` is the headless variant for `dock serve`: listens at mount and
//! hands tickets to the parent process over stdout (`"gateway.serve"`).

mod bind;
pub mod devices;
mod handle;
mod http;
mod image_store;
mod jobs;
mod methods;
mod pairing;
mod plugin;
mod protocol;
mod rpc;
mod serve;
mod subagents;
mod threads;
mod transcript;
mod workflows;
mod ws;

pub mod handlers;

pub use handle::GatewayHandle;
pub use methods::{
    method, register_methods, GatewayMethods, MethodHandler, MethodPolicy, GATEWAY_METHODS,
};
pub use plugin::{
    features, gateway, gateway_bind, gateway_idle, gateway_remote, gateway_serve, DEFAULT_BIND,
};
pub use protocol::{RpcError, CAPABILITIES, LIVE_THREAD_ID, PROTOCOL_VERSION};
pub use serve::{ServeConfig, ServeControl, GATEWAY_SERVE};

pub const GATEWAY: &str = cordis_spine::GATEWAY;
pub const GATEWAY_PAIRING: &str = cordis_spine::GATEWAY_PAIRING;
