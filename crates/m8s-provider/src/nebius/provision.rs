//! Owner-side single-use provisioning over pinned SSH. Call only with an
//! authenticated observation of this exact launch and a separately scoped token.
use super::{destroy::Target, https};
use crate::public_ipv4;
use crate::{
    Error, Result,
    vast::provision::{ProvisioningSession, encode},
};
use m8s_secrets::SecretValue;
use serde_json::Value;
use std::{net::Ipv4Addr, path::Path};

const MAGIC: &[u8] = b"M8S-NEBIUS-PROVISION-V1\n";

/// The owner supplies the SSH host key from the exact instance's authenticated
/// serial log and the IP from a fresh inventory. Never trust an SSH key scan.
pub struct Observation {
    pub instance_id: String,
    pub ip: Ipv4Addr,
    pub host_key: String,
    pub image_sha256: String,
}

pub struct Packet {
    instance: String,
    image: String,
    body: SecretValue,
}
impl Packet {
    pub fn new(
        target: &Target,
        config: &Value,
        nonce: SecretValue,
        node_key: SecretValue,
        bearer: SecretValue,
    ) -> Result<Self> {
        target.url()?;
        if config["instance_id"] != target.instance_id {
            return Err(Error::Invalid);
        }
        https::authorization(&bearer)?;
        let public = serde_json::to_vec(target).map_err(|_| Error::Invalid)?;
        let (mut frame, image) = encode(
            config,
            &nonce,
            &node_key,
            &target.instance_id,
            "m8s.nebius-node/v1",
            MAGIC,
            4 + public.len() + bearer.expose().len(),
        )?;
        frame.extend_from_slice(&(public.len() as u32).to_be_bytes());
        frame.extend_from_slice(&public);
        frame.extend_from_slice(bearer.expose());
        Ok(Self {
            instance: target.instance_id.clone(),
            image: image.into(),
            body: SecretValue::new(frame),
        })
    }
    fn check(&self, observed: &Observation) -> Result<()> {
        let key = observed
            .host_key
            .strip_prefix("ssh-ed25519 ")
            .ok_or(Error::Invalid)?;
        if self.instance != observed.instance_id
            || self.image != observed.image_sha256
            || !public_ipv4(observed.ip)
            || key.len() != 68
            || !key.starts_with("AAAAC3NzaC1lZDI1NTE5AAAAI")
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b))
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    pub async fn send(self, observed: &Observation, root: &Path) -> Result<ProvisioningSession> {
        self.check(observed)?;
        ProvisioningSession::start_pinned(
            (observed.ip, 2222).into(),
            &observed.host_key,
            root,
            &root.join("provision-key"),
            self.body,
            false,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    const ID: &str = "computeinstance-synthetic";
    fn packet(id: &str) -> Result<Packet> {
        let target = Target {
            instance_id: ID.into(),
            project: "project-a".into(),
            owner: "owner".into(),
            node_uid: "node".into(),
            tier: "gpu".into(),
        };
        let config = serde_json::json!({"schema":"m8s.nebius-node/v1","instance_id":id,"container_id":id,
            "image_sha256":"a".repeat(64),"owner_endpoint":"b".repeat(64),
            "owner_signing_key":"c".repeat(64),"mesh_owner_id":"d".repeat(64),
            "owner_address":"127.0.0.1:1","bind_address":"0.0.0.0:40100",
            "trust":{},"program":"/opt/mesh/mesh-llm",
            "gguf":"/models/qwen2.5-0.5b-instruct-q4_k_m.gguf",
            "material_root":"/var/lib/m8s/material","model":"qwen2.5-0.5b-instruct-q4_k_m",
            "heartbeat_ttl_seconds":30,"max_lifetime_seconds":600,"port":9337,"console_port":9338});
        Packet::new(
            &target,
            &config,
            SecretValue::new(vec![1; 32]),
            SecretValue::new(vec![2; 32]),
            SecretValue::new(b"synthetic.token".to_vec()),
        )
    }
    #[test]
    fn mismatched_id_image_route_and_key_rejected_before_ssh() {
        assert!(packet("computeinstance-foreign").is_err());
        let packet = packet(ID).unwrap();
        let mut observation = Observation {
            instance_id: ID.into(),
            ip: Ipv4Addr::new(8, 8, 8, 8),
            image_sha256: "a".repeat(64),
            host_key: format!("ssh-ed25519 {:A<68}", "AAAAC3NzaC1lZDI1NTE5AAAAI"),
        };
        packet.check(&observation).unwrap();
        observation.ip = Ipv4Addr::LOCALHOST;
        assert!(packet.check(&observation).is_err());
        observation.ip = Ipv4Addr::new(8, 8, 8, 8);
        observation.instance_id.push('x');
        assert!(packet.check(&observation).is_err());
        observation.instance_id.pop();
        observation.image_sha256 = "b".repeat(64);
        assert!(packet.check(&observation).is_err());
        observation.image_sha256 = "a".repeat(64);
        observation.host_key.push('\n');
        assert!(packet.check(&observation).is_err());
    }
    #[test]
    fn deployed_receiver_reads_exact_prefix_leaving_token_on_pipe() {
        let receiver =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/container/vast_provision.py");
        let mut child = Command::new("/usr/bin/python3")
            .args([
                "-I",
                "-B",
                "-c",
                r#"
import sys,runpy,json,os
module=runpy.run_path(sys.argv[1])
raw,nonce,key,target=module["nebius_packet"](sys.stdin.buffer.raw,"computeinstance-synthetic")
assert json.loads(raw)["instance_id"] == json.loads(target)["instance_id"]
assert nonce == bytes([1])*32 and key == b"02"*32
assert b"synthetic.token" not in raw+target
assert os.read(0,4096) == b"synthetic.token"
assert os.read(0,1) == b""
"#,
            ])
            .arg(receiver)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(packet(ID).unwrap().body.expose())
            .unwrap();
        assert!(child.wait().unwrap().success());
    }
}
