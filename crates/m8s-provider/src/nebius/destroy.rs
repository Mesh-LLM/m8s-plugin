//! Single-VM teardown. The trusted owner must independently verify that the
//! short-lived bearer has an IAM permit for this VM only. Never use account keys.
use super::{NODE, OWNER, TIER, VERSION, component, https, wire};
use crate::{Error, Result};
use m8s_secrets::SecretValue;
use serde::Deserialize;

/// Immutable facts from the owner launch record. Never discover targets by label.
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub instance_id: String,
    pub project: String,
    pub owner: String,
    pub node_uid: String,
    pub tier: String,
}
impl Target {
    pub(super) fn url(&self) -> Result<reqwest::Url> {
        if !self
            .instance_id
            .strip_prefix("computeinstance-")
            .is_some_and(component)
            || !self.project.strip_prefix("project-").is_some_and(component)
            || ![
                &self.instance_id,
                &self.project,
                &self.owner,
                &self.node_uid,
                &self.tier,
            ]
            .iter()
            .all(|s| component(s))
        {
            return Err(Error::Invalid);
        }
        reqwest::Url::parse(&format!(
            "{}/compute/v1/instances/{}",
            https::ORIGIN,
            self.instance_id
        ))
        .map_err(|_| Error::Invalid)
    }
    fn check(&self, vm: &wire::Vm) -> Result<()> {
        let md = &vm.metadata;
        if md.id != self.instance_id
            || md.parent_id != self.project
            || md.labels.get(OWNER) != Some(&self.owner)
            || md.labels.get(NODE) != Some(&self.node_uid)
            || md.labels.get(TIER) != Some(&self.tier)
            || md.labels.get(VERSION).map(String::as_str) != Some("1")
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

trait Backend {
    fn get(&self, url: &reqwest::Url) -> Result<wire::Vm>;
    fn delete(&self, url: &reqwest::Url) -> Result<wire::Operation>;
}
struct Https {
    client: reqwest::blocking::Client,
    bearer: SecretValue,
}
impl Backend for Https {
    fn get(&self, url: &reqwest::Url) -> Result<wire::Vm> {
        https::exchange(self.client.get(url.clone()), &self.bearer)
    }
    fn delete(&self, url: &reqwest::Url) -> Result<wire::Operation> {
        https::exchange(self.client.delete(url.clone()), &self.bearer)
    }
}

struct Session<B> {
    target: Target,
    url: reqwest::Url,
    backend: B,
    acknowledged: bool,
}
impl<B: Backend> Session<B> {
    fn start(target: Target, backend: B) -> Result<Self> {
        let url = target.url()?;
        let vm = backend.get(&url)?;
        target.check(&vm)?;
        if vm.status.state != "RUNNING" {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            target,
            url,
            backend,
            acknowledged: false,
        })
    }
    fn destroy(&mut self) -> Result<()> {
        if !self.acknowledged {
            let vm = self.backend.get(&self.url)?;
            self.target.check(&vm)?;
            self.backend
                .delete(&self.url)?
                .validate(Some(&self.target.instance_id))?;
            self.acknowledged = true;
        }
        Ok(())
    }
}

/// No target override, list, arbitrary URL, or absence inference. Only the
/// independent owner inventory can confirm VM, disk and allocation removal.
pub struct ScopedDestroyHttps(Session<Https>);
impl ScopedDestroyHttps {
    pub fn connect(target: Target, bearer: SecretValue) -> Result<Self> {
        let backend = Https {
            client: https::client()?,
            bearer,
        };
        Session::start(target, backend).map(Self)
    }
    /// Success means the operation was acknowledged, never confirmed absence.
    pub fn destroy(&mut self) -> Result<()> {
        self.0.destroy()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;
    const ID: &str = "computeinstance-abc";
    fn target() -> Target {
        Target {
            instance_id: ID.into(),
            project: "project-a".into(),
            owner: "alice".into(),
            node_uid: "one".into(),
            tier: "gpu".into(),
        }
    }
    #[derive(Default)]
    struct Fake {
        changed: Cell<bool>,
        deletes: Cell<u32>,
        wrong_reply: bool,
    }
    impl Backend for &Fake {
        fn get(&self, url: &reqwest::Url) -> Result<wire::Vm> {
            assert_eq!(
                url.as_str(),
                "https://api.nebius.cloud/compute/v1/instances/computeinstance-abc"
            );
            let owner = if self.changed.get() { "bob" } else { "alice" };
            Ok(serde_json::from_value(json!({
                "metadata":{"id":ID,"parentId":"project-a","labels":{"m8s-owner":owner,"m8s-node-uid":"one","m8s-tier":"gpu","m8s-version":"1"}},
                "spec":{"resources":{"platform":"gpu-b300-sxm","preset":"1gpu-24vcpu-346gb"}},
                "status":{"state":"RUNNING"}
            })).unwrap())
        }
        fn delete(&self, url: &reqwest::Url) -> Result<wire::Operation> {
            assert_eq!(*url, target().url().unwrap());
            self.deletes.set(self.deletes.get() + 1);
            Ok(wire::Operation {
                id: "operation-1".into(),
                resource_id: if self.wrong_reply { "other" } else { ID }.into(),
                status: None,
            })
        }
    }
    #[test]
    fn invalid_routes_refused_before_transport() {
        for id in [
            "42",
            "computeinstance-",
            "computeinstance-../other",
            "computeinstance-x?y",
            "computeinstance-a#b",
        ] {
            let mut t = target();
            t.instance_id = id.into();
            assert!(Session::start(t, &Fake::default()).is_err());
        }
    }
    #[test]
    fn identity_rechecked_immediately_before_delete() {
        let fake = Fake::default();
        let mut session = Session::start(target(), &fake).unwrap();
        fake.changed.set(true);
        assert!(session.destroy().is_err());
        assert_eq!(fake.deletes.get(), 0);
    }
    #[test]
    fn all_binding_fields_required() {
        let fake = Fake::default();
        let vm = (&fake).get(&target().url().unwrap()).unwrap();
        for mutate in [
            (|t: &mut Target| t.instance_id.push('x')) as fn(&mut Target),
            |t| t.project.push('x'),
            |t| t.owner.push('x'),
            |t| t.node_uid.push('x'),
            |t| t.tier.push('x'),
        ] {
            let mut t = target();
            mutate(&mut t);
            assert!(t.check(&vm).is_err());
        }
    }
    #[test]
    fn only_exact_acknowledgement_suppresses_repeated_delete() {
        let fake = Fake::default();
        let mut session = Session::start(target(), &fake).unwrap();
        session.destroy().unwrap();
        session.destroy().unwrap();
        assert_eq!(fake.deletes.get(), 1);
        let wrong = Fake {
            wrong_reply: true,
            ..Default::default()
        };
        assert!(Session::start(target(), &wrong).unwrap().destroy().is_err());
    }
}
