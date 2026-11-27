//! Networks, invites, and the owner-signed membership and revocation lists.
//!
//! One person creates a network and is its owner. Invites are one-time links holding the
//! network ID, the owner's node ID, a one-time secret and an expiry (48 hours by default).
//! The owner's node signs each new member into a membership list that every node keeps a
//! copy of. Removing a member adds them to a signed revocation list; nodes drop
//! connections to revoked IDs at once.

use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::net::SocketAddr;

use anyhow::{bail, Context, Result};
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use iroh::{EndpointId, SecretKey, Signature};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::paths::{read_json, write_json, ClankerPaths};

pub const INVITE_SCHEME: &str = "p2pclanker://join/";
pub const DEFAULT_INVITE_TTL_HOURS: i64 = 48;

/// A JSON payload signed by the network owner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound = "")]
pub struct Signed<T> {
    pub payload: String,
    pub signature: String,
    #[serde(skip)]
    _t: PhantomData<T>,
}

impl<T: Serialize + DeserializeOwned> Signed<T> {
    pub fn sign(value: &T, key: &SecretKey) -> Result<Self> {
        let payload = serde_json::to_string(value)?;
        let sig = key.sign(payload.as_bytes());
        Ok(Self {
            payload,
            signature: hex::encode(sig.to_bytes()),
            _t: PhantomData,
        })
    }

    pub fn verify(&self, owner: &EndpointId) -> Result<T> {
        let bytes: [u8; 64] = hex::decode(&self.signature)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("bad signature length"))?;
        owner
            .verify(self.payload.as_bytes(), &Signature::from_bytes(&bytes))
            .map_err(|_| anyhow::anyhow!("signature does not match the network owner"))?;
        Ok(serde_json::from_str(&self.payload)?)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub node_id: EndpointId,
    pub display_name: String,
    pub joined_at: DateTime<Utc>,
    pub works_for_others: bool,
    pub allow_abliterated: bool,
    /// Direct address hints known at join time (discovery finds the rest).
    #[serde(default)]
    pub addrs: Vec<SocketAddr>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MembershipList {
    pub network_id: String,
    pub version: u64,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RevocationList {
    pub network_id: String,
    pub version: u64,
    pub revoked: Vec<EndpointId>,
}

/// What an invite link carries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Invite {
    pub v: u8,
    pub network_id: String,
    pub network_name: String,
    pub owner_id: EndpointId,
    pub owner_name: String,
    #[serde(default)]
    pub owner_addrs: Vec<SocketAddr>,
    /// One-time secret, hex.
    pub secret: String,
    pub expires_at: DateTime<Utc>,
}

impl Invite {
    pub fn to_link(&self) -> String {
        let json = serde_json::to_vec(self).expect("invite serializes");
        format!(
            "{INVITE_SCHEME}{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
        )
    }

    pub fn parse(link: &str) -> Result<Self> {
        let body = link
            .trim()
            .strip_prefix(INVITE_SCHEME)
            .context("not a p2pClanker invite link")?;
        let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(body.trim_end_matches('/'))
            .context("invite link is damaged")?;
        let inv: Invite = serde_json::from_slice(&json).context("invite link is damaged")?;
        if inv.v != 1 {
            bail!("invite was made by a newer version of p2pClanker");
        }
        Ok(inv)
    }

    pub fn is_expired(&self) -> bool {
        Utc::now() > self.expires_at
    }
}

/// The consent screen's answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Consent {
    pub join: bool,
    pub works_for_others: bool,
    pub allow_abliterated: bool,
}

/// Invite issued by the owner; only the secret's hash is kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssuedInvite {
    pub secret_sha256: String,
    pub expires_at: DateTime<Utc>,
    pub used_by: Option<EndpointId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkState {
    pub network_id: String,
    pub name: String,
    pub owner: EndpointId,
    pub owner_name: String,
    pub membership: Signed<MembershipList>,
    pub revocations: Signed<RevocationList>,
    /// Owner only.
    #[serde(default)]
    pub invites: Vec<IssuedInvite>,
}

impl NetworkState {
    /// Create a new network owned by `key`.
    pub fn create(
        name: &str,
        key: &SecretKey,
        owner_name: &str,
        addrs: Vec<SocketAddr>,
    ) -> Result<Self> {
        let network_id = hex::encode(rand::random::<[u8; 16]>());
        let owner = key.public();
        let members = MembershipList {
            network_id: network_id.clone(),
            version: 1,
            members: vec![Member {
                node_id: owner,
                display_name: owner_name.to_string(),
                joined_at: Utc::now(),
                works_for_others: true,
                allow_abliterated: false,
                addrs,
            }],
        };
        let revs = RevocationList {
            network_id: network_id.clone(),
            version: 1,
            revoked: vec![],
        };
        Ok(Self {
            membership: Signed::sign(&members, key)?,
            revocations: Signed::sign(&revs, key)?,
            network_id,
            name: name.to_string(),
            owner,
            owner_name: owner_name.to_string(),
            invites: vec![],
        })
    }

    pub fn members(&self) -> MembershipList {
        self.membership
            .verify(&self.owner)
            .expect("stored membership is verified on write")
    }

    pub fn revoked(&self) -> RevocationList {
        self.revocations
            .verify(&self.owner)
            .expect("stored revocations are verified on write")
    }

    pub fn is_member(&self, id: &EndpointId) -> bool {
        !self.is_revoked(id) && self.members().members.iter().any(|m| &m.node_id == id)
    }

    pub fn is_revoked(&self, id: &EndpointId) -> bool {
        self.revoked().revoked.contains(id)
    }

    pub fn member(&self, id: &EndpointId) -> Option<Member> {
        self.members()
            .members
            .into_iter()
            .find(|m| &m.node_id == id)
    }

    /// Owner: issue a one-time invite.
    pub fn issue_invite(
        &mut self,
        key: &SecretKey,
        ttl: Duration,
        owner_addrs: Vec<SocketAddr>,
    ) -> Result<Invite> {
        self.require_owner(key)?;
        let secret = hex::encode(rand::random::<[u8; 32]>());
        let expires_at = Utc::now() + ttl;
        self.invites.retain(|i| i.expires_at > Utc::now());
        self.invites.push(IssuedInvite {
            secret_sha256: sha256_hex(&secret),
            expires_at,
            used_by: None,
        });
        Ok(Invite {
            v: 1,
            network_id: self.network_id.clone(),
            network_name: self.name.clone(),
            owner_id: self.owner,
            owner_name: self.owner_name.clone(),
            owner_addrs,
            secret,
            expires_at,
        })
    }

    /// Owner: redeem an invite secret for `member`. One-time, must not be expired.
    pub fn redeem_invite(&mut self, key: &SecretKey, secret: &str, member: Member) -> Result<()> {
        self.require_owner(key)?;
        if self.is_revoked(&member.node_id) {
            bail!("this PC was removed from the network");
        }
        let h = sha256_hex(secret);
        let inv = self
            .invites
            .iter_mut()
            .find(|i| i.secret_sha256 == h)
            .context("invite not recognised")?;
        if inv.used_by.is_some() && inv.used_by != Some(member.node_id) {
            bail!("invite already used");
        }
        if Utc::now() > inv.expires_at {
            bail!("invite expired");
        }
        inv.used_by = Some(member.node_id);
        let mut list = self.members();
        list.members.retain(|m| m.node_id != member.node_id);
        list.members.push(member);
        list.version += 1;
        self.membership = Signed::sign(&list, key)?;
        Ok(())
    }

    /// Owner: remove a member and add them to the revocation list.
    pub fn revoke(&mut self, key: &SecretKey, id: EndpointId) -> Result<()> {
        self.require_owner(key)?;
        if id == self.owner {
            bail!("the owner cannot be removed");
        }
        let mut list = self.members();
        list.members.retain(|m| m.node_id != id);
        list.version += 1;
        self.membership = Signed::sign(&list, key)?;
        let mut revs = self.revoked();
        if !revs.revoked.contains(&id) {
            revs.revoked.push(id);
        }
        revs.version += 1;
        self.revocations = Signed::sign(&revs, key)?;
        Ok(())
    }

    /// Adopt newer signed lists received from a peer. Returns true if anything changed.
    pub fn merge(
        &mut self,
        membership: Option<&Signed<MembershipList>>,
        revocations: Option<&Signed<RevocationList>>,
    ) -> Result<bool> {
        let mut changed = false;
        if let Some(m) = membership {
            let new = m.verify(&self.owner)?;
            if new.network_id != self.network_id {
                bail!("membership list is for another network");
            }
            if new.version > self.members().version {
                self.membership = m.clone();
                changed = true;
            }
        }
        if let Some(r) = revocations {
            let new = r.verify(&self.owner)?;
            if new.network_id != self.network_id {
                bail!("revocation list is for another network");
            }
            if new.version > self.revoked().version {
                self.revocations = r.clone();
                changed = true;
            }
        }
        Ok(changed)
    }

    fn require_owner(&self, key: &SecretKey) -> Result<()> {
        if key.public() != self.owner {
            bail!("only the network owner can do this");
        }
        Ok(())
    }
}

pub fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// `config/network.json`: node identity key, the network this node belongs to, and
/// address hints for peers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkFile {
    /// Ed25519 secret key, hex. Its public key is this node's ID.
    pub secret_key: String,
    pub network: Option<NetworkState>,
    /// Set when the owner removed this PC.
    #[serde(default)]
    pub removed_from: Option<String>,
    #[serde(default)]
    pub addr_book: BTreeMap<EndpointId, Vec<SocketAddr>>,
}

impl NetworkFile {
    pub fn load_or_create(paths: &ClankerPaths) -> Result<Self> {
        if let Some(f) = read_json::<NetworkFile>(&paths.network_json())? {
            return Ok(f);
        }
        let f = NetworkFile {
            secret_key: hex::encode(SecretKey::generate().to_bytes()),
            network: None,
            removed_from: None,
            addr_book: BTreeMap::new(),
        };
        f.save(paths)?;
        Ok(f)
    }

    pub fn save(&self, paths: &ClankerPaths) -> Result<()> {
        write_json(&paths.network_json(), self)
    }

    pub fn secret(&self) -> Result<SecretKey> {
        let b: [u8; 32] = hex::decode(&self.secret_key)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("bad node key"))?;
        Ok(SecretKey::from_bytes(&b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(k: &SecretKey, name: &str) -> Member {
        Member {
            node_id: k.public(),
            display_name: name.into(),
            joined_at: Utc::now(),
            works_for_others: true,
            allow_abliterated: false,
            addrs: vec![],
        }
    }

    #[test]
    fn invite_link_round_trip_and_one_time_use() {
        let owner = SecretKey::generate();
        let mut net = NetworkState::create("friends", &owner, "tim", vec![]).unwrap();
        let inv = net
            .issue_invite(&owner, Duration::hours(48), vec![])
            .unwrap();
        let link = inv.to_link();
        assert!(link.starts_with(INVITE_SCHEME));
        assert_eq!(Invite::parse(&link).unwrap(), inv);
        assert!(!inv.is_expired());

        let alice = SecretKey::generate();
        net.redeem_invite(&owner, &inv.secret, member(&alice, "alice"))
            .unwrap();
        assert!(net.is_member(&alice.public()));
        assert_eq!(net.members().version, 2);

        let bob = SecretKey::generate();
        let err = net
            .redeem_invite(&owner, &inv.secret, member(&bob, "bob"))
            .unwrap_err();
        assert!(err.to_string().contains("already used"));
        assert!(net
            .redeem_invite(&owner, "nope", member(&bob, "bob"))
            .is_err());
    }

    #[test]
    fn expired_invites_are_refused() {
        let owner = SecretKey::generate();
        let mut net = NetworkState::create("n", &owner, "tim", vec![]).unwrap();
        let inv = net
            .issue_invite(&owner, Duration::seconds(-1), vec![])
            .unwrap();
        assert!(inv.is_expired());
        let a = SecretKey::generate();
        assert!(net
            .redeem_invite(&owner, &inv.secret, member(&a, "a"))
            .is_err());
    }

    #[test]
    fn only_owner_signs_and_revocation_spreads() {
        let owner = SecretKey::generate();
        let mut net = NetworkState::create("n", &owner, "tim", vec![]).unwrap();
        let inv = net
            .issue_invite(&owner, Duration::hours(1), vec![])
            .unwrap();
        let a = SecretKey::generate();
        net.redeem_invite(&owner, &inv.secret, member(&a, "a"))
            .unwrap();

        // A member's copy of the network.
        let mut copy = net.clone();
        copy.invites.clear();
        assert!(
            copy.issue_invite(&a, Duration::hours(1), vec![]).is_err(),
            "members cannot invite"
        );
        assert!(copy.revoke(&a, owner.public()).is_err());

        net.revoke(&owner, a.public()).unwrap();
        assert!(!net.is_member(&a.public()) && net.is_revoked(&a.public()));
        assert!(copy
            .merge(Some(&net.membership), Some(&net.revocations))
            .unwrap());
        assert!(copy.is_revoked(&a.public()));
        assert!(
            !copy
                .merge(Some(&net.membership), Some(&net.revocations))
                .unwrap(),
            "idempotent"
        );

        // A forged list (signed by a member) is rejected.
        let mut forged = net.members();
        forged.version += 10;
        forged.members.push(member(&SecretKey::generate(), "evil"));
        let forged = Signed::sign(&forged, &a).unwrap();
        assert!(copy.merge(Some(&forged), None).is_err());
    }
}
