//! Optional REST gateway client: fixed origin, GET only, no retries or redirects.
//! No implicit credentials/environment/CLI execution, token exchange or mutations.
use super::https::{self, ORIGIN};
use super::{Transport, component, wire};
use crate::{Error, Result};
use m8s_secrets::SecretValue;
use serde::de::DeserializeOwned;

/// Token supplier is called only at an allowed read boundary. No Debug/Serialize
/// or secret accessors. Refresh/expiry is the caller's explicit responsibility.
/// Construct/use from synchronous code, outside a Tokio runtime.
/// ```compile_fail
/// use m8s_provider::nebius::readonly::ReadonlyHttps;
/// let client = ReadonlyHttps::new(|| Err(m8s_provider::Error::Unavailable)).unwrap();
/// println!("{client:?}");
/// ```
/// ```compile_fail
/// use m8s_provider::nebius::readonly::ReadonlyHttps;
/// let client = ReadonlyHttps::new(|| Err(m8s_provider::Error::Unavailable)).unwrap();
/// let _ = serde_json::to_string(&client);
/// ```
pub struct ReadonlyHttps<S> {
    client: reqwest::blocking::Client,
    supplier: S,
}
impl<S: FnMut() -> Result<SecretValue>> ReadonlyHttps<S> {
    /// Construction does not fetch tokens or contact Nebius.
    pub fn new(supplier: S) -> Result<Self> {
        let client = https::client()?;
        Ok(Self { client, supplier })
    }
    fn read<T: DeserializeOwned>(
        &mut self,
        resource: Resource,
        project: &str,
        token: &str,
    ) -> Result<wire::Page<T>> {
        let url = read_url(resource, project, token)?;
        // Validate the route before obtaining/exposing a credential.
        let secret = (self.supplier)()?;
        https::exchange(self.client.get(url), &secret)
    }
}
impl<S: FnMut() -> Result<SecretValue>> Transport for ReadonlyHttps<S> {
    fn instances(&mut self, project: &str, token: &str) -> Result<wire::Page<wire::Vm>> {
        self.read(Resource::Instances, project, token)
    }
    fn platforms(&mut self, project: &str, token: &str) -> Result<wire::Page<wire::Platform>> {
        self.read(Resource::Platforms, project, token)
    }
    fn quotas(&mut self, project: &str, token: &str) -> Result<wire::Page<wire::Quota>> {
        self.read(Resource::Quotas, project, token)
    }
    // Defaults refuse fixture create/delete, before supplier or network access.
}
#[derive(Clone, Copy)]
enum Resource {
    Instances,
    Platforms,
    Quotas,
}
fn read_url(resource: Resource, project: &str, token: &str) -> Result<reqwest::Url> {
    if !component(project) || token.len() > 4096 {
        return Err(Error::Invalid);
    }
    // Aggregated VM rows can include large cloud-init fields before redaction.
    let page_size = if matches!(resource, Resource::Instances) {
        "16"
    } else {
        "1000"
    };
    let path = match resource {
        Resource::Instances => "/compute/v1/instances/list-aggregated",
        Resource::Platforms => "/compute/v1/platforms",
        Resource::Quotas => "/quotas/v1/quota-allowances",
    };
    let mut url = reqwest::Url::parse(ORIGIN).map_err(|_| Error::Invalid)?;
    url.set_path(path);
    url.query_pairs_mut()
        .append_pair("parentId", project)
        .append_pair("pageSize", page_size)
        .append_pair("pageToken", token);
    Ok(url)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    #[test]
    fn constructor_and_mutations_never_obtain_credentials() {
        let calls = Cell::new(0);
        let mut client = ReadonlyHttps::new(|| {
            calls.set(calls.get() + 1);
            Err(Error::Unavailable)
        })
        .unwrap();
        assert_eq!(calls.get(), 0);
        assert!(client.delete_fixture("computeinstance-fixture").is_err());
        assert!(
            client
                .create_fixture(super::super::FixtureLaunch {
                    project: "project-fixture".into(),
                    platform: "fixture".into(),
                    preset: "fixture".into(),
                    labels: Default::default(),
                })
                .is_err()
        );
        assert!(client.instances("../other", "").is_err());
        assert_eq!(calls.get(), 0);
    }
    #[test]
    fn fixed_routes_and_escaped_pagination() {
        for (resource, path) in [
            (Resource::Instances, "/compute/v1/instances/list-aggregated"),
            (Resource::Platforms, "/compute/v1/platforms"),
            (Resource::Quotas, "/quotas/v1/quota-allowances"),
        ] {
            let url = read_url(resource, "project-fixture", "a&parentId=foreign#/").unwrap();
            assert_eq!(url.origin().ascii_serialization(), ORIGIN);
            assert_eq!(url.path(), path);
            let pairs = url.query_pairs().collect::<Vec<_>>();
            assert_eq!(pairs.len(), 3);
            assert_eq!(pairs[0].1, "project-fixture");
            assert_eq!(
                pairs[1].1,
                if path.ends_with("list-aggregated") {
                    "16"
                } else {
                    "1000"
                }
            );
            assert_eq!(pairs[2].1, "a&parentId=foreign#/");
        }
    }
}
