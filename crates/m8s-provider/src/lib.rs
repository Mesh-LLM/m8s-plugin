//! Provider contracts only; implementations live outside the policy crate.
use m8s_core::{Instance, Observation, Offer};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("provider unavailable; outcome is uncertain")]
    Unavailable,
    #[error("mock storage error")]
    Storage,
    #[error("invalid launch request")]
    Invalid,
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug)]
pub struct LaunchSpec {
    pub owner: String,
    pub node_uid: String,
    pub tier: String,
}
pub trait Provider {
    fn id(&self) -> &'static str;
    fn search(&mut self) -> Result<Vec<Offer>>;
    /// Implementations must key idempotency by node_uid, not invent an intent on retry.
    fn launch(&mut self, offer: &Offer, spec: &LaunchSpec) -> Result<Instance>;
    fn describe(&mut self, id: &str) -> Result<Observation>;
    /// Successful result is a complete owner-scoped snapshot.
    fn list_owned(&mut self, owner: &str) -> Result<Vec<Instance>>;
    /// An acknowledgement is NOT confirmation of absence.
    fn destroy(&mut self, id: &str) -> Result<()>;
}

#[cfg(feature = "local")]
pub mod local;
/// Deterministic mock with optional persistent state.
pub mod mock;
pub mod vast;

pub mod nebius;

#[cfg(any(feature = "vast-launch-https", all(unix, feature = "nebius-provision")))]
pub(crate) fn public_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    // Do not let provider data turn provisioning into local/private-network SSH.
    !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_multicast()
        && !ip.is_broadcast()
        && !ip.is_documentation()
        && a != 0
        && a < 224
        && !(a == 100 && (64..=127).contains(&b))
        && !(a == 198 && (b == 18 || b == 19))
        && !(a == 192 && b == 0)
}
