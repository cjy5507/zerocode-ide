//! The phone app's tailnet seat: this PC's own Tailscale address, for a
//! phone of the person's own on their tailnet, when Tailscale already runs
//! here.
//!
//! Nothing here changes Tailscale — no login, no Serve, no setting. It reads
//! the installed CLI alone (never PATH), each read within [`CLI_WAIT`]:
//! `tailscale status --json` for this machine's own address and the user who
//! owns it, and `tailscale whois --json` for the peer of a pairing's own
//! connection. An address in 100.64.0.0/10 says nothing about who is behind
//! it: a pairing through the seat goes on only for a device of this
//! machine's owner that holds that address itself, carries no tag, was not
//! shared in by another user and routes nothing besides its own addresses.
//! A header names nobody. After the pairing, the phone's token is what
//! counts, as on the other roads.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use serde_json::Value;

use super::tailscale::{Cli as _, Installed};

/// How long one read of the CLI may take, in all.
const CLI_WAIT: Duration = Duration::from_secs(5);
/// Tailscale's own service address (MagicDNS and the like), never a node's.
const SERVICE: Ipv4Addr = Ipv4Addr::new(100, 100, 100, 100);

/// An address Tailscale assigns a node: 100.64.0.0/10, outside ChromeOS's
/// 100.115.92.0/23 and the service address (`net/tsaddr`).
pub(super) fn assigned(ip: Ipv4Addr) -> bool {
    let [first, second, third, _] = ip.octets();
    first == 100
        && (64..128).contains(&second)
        && !(second == 115 && (92..94).contains(&third))
        && ip != SERVICE
}

/// The peer a connection to the tailnet seat came from, when it may reach
/// the seat at all: an address Tailscale assigns. Tests reach the seat on
/// loopback.
pub(super) fn peer(ip: IpAddr) -> Option<Ipv4Addr> {
    let IpAddr::V4(ip) = ip.to_canonical() else {
        return None;
    };
    (assigned(ip) || (cfg!(test) && ip.is_loopback())).then_some(ip)
}

/// This machine on the tailnet, as `tailscale status --json` says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Own {
    /// Its first address Tailscale assigned (`Self.TailscaleIPs`).
    pub(super) ip: Ipv4Addr,
    /// The Tailscale user who owns it (`Self.UserID`).
    pub(super) owner: i64,
}

/// This machine on the tailnet now, from the installed CLI: `None` while
/// Tailscale is not installed, not Running, or says anything [`of_status`]
/// does not take.
pub(super) fn own() -> Option<Own> {
    of_status(&read(&["status".to_string(), "--json".to_string()]).ok()?)
}

/// `tailscale whois --json` for `peer`, from the installed CLI.
pub(super) fn whois(peer: Ipv4Addr) -> Result<Value, String> {
    read(&["whois".to_string(), "--json".to_string(), peer.to_string()])
}

fn read(args: &[String]) -> Result<Value, String> {
    let cli = Installed::find_within(CLI_WAIT).ok_or_else(|| "tailscale".to_string())?;
    let text = cli.run(args)?;
    serde_json::from_str(&text).map_err(|error| format!("tailscale: {error}"))
}

/// This machine on the tailnet, while Tailscale is Running and the machine
/// is not tagged — a tagged machine has no owner a phone could match. Its
/// owner is `Self.UserID`, and only while `User` holds that user's profile;
/// its address the first of `Self.TailscaleIPs` that Tailscale assigns,
/// written as a canonical IPv4 address.
pub(super) fn of_status(status: &Value) -> Option<Own> {
    if status.get("BackendState")?.as_str()? != "Running" {
        return None;
    }
    let me = status.get("Self")?;
    if tagged(me.get("Tags"))? {
        return None;
    }
    let owner = user_id(me.get("UserID")?)?;
    let profile = status.get("User")?.get(owner.to_string())?;
    if user_id(profile.get("ID")?)? != owner || profile.get("LoginName")?.as_str()?.is_empty() {
        return None;
    }
    let ip = me
        .get("TailscaleIPs")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|text| {
            text.parse::<Ipv4Addr>()
                .ok()
                .filter(|ip| ip.to_string() == text)
        })
        .find(|ip| assigned(*ip))?;
    Some(Own { ip, owner })
}

/// Whether `tailscale whois --json` for `peer` names a device of `owner`'s
/// own: its node holds `peer` itself, belongs to `owner` and to nobody else
/// — no tag, no other user who shared it in — and routes no address besides
/// its own. Anything else, or anything this does not read, vouches for
/// nobody.
pub(super) fn vouches(whois: &Value, peer: Ipv4Addr, owner: i64) -> bool {
    vouched(whois, peer, owner) == Some(true)
}

fn vouched(whois: &Value, peer: Ipv4Addr, owner: i64) -> Option<bool> {
    let node = whois.get("Node")?;
    let profile = whois.get("UserProfile")?;
    let owned = user_id(node.get("User")?)? == owner && user_id(profile.get("ID")?)? == owner;
    let untagged = !tagged(node.get("Tags"))?;
    let unshared = match node.get("Sharer") {
        None | Some(Value::Null) => true,
        Some(sharer) => sharer.as_i64()? == 0,
    };
    let addresses = node.get("Addresses")?.as_array()?;
    let peer_prefix = format!("{peer}/32");
    let holds = addresses
        .iter()
        .any(|prefix| prefix.as_str() == Some(peer_prefix.as_str()));
    let routes_only_its_own = match node.get("AllowedIPs") {
        None | Some(Value::Null) => true,
        Some(allowed) => allowed
            .as_array()?
            .iter()
            .all(|prefix| addresses.contains(prefix)),
    };
    Some(owned && untagged && unshared && holds && routes_only_its_own)
}

/// A Tailscale user id: a positive JSON number.
fn user_id(value: &Value) -> Option<i64> {
    value.as_i64().filter(|id| *id > 0)
}

/// Whether a node's `Tags` name any tag; `None` when they are not a list of
/// tags.
fn tagged(tags: Option<&Value>) -> Option<bool> {
    match tags {
        None | Some(Value::Null) => Some(false),
        Some(Value::Array(tags)) => tags
            .iter()
            .all(Value::is_string)
            .then_some(!tags.is_empty()),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const OWNER: i64 = 42;
    const PHONE: Ipv4Addr = Ipv4Addr::new(100, 101, 102, 104);

    /// `tailscale status --json` of a Running, untagged machine of
    /// [`OWNER`] at 100.101.102.103, as Tailscale writes it.
    fn running() -> Value {
        json!({
            "BackendState": "Running",
            "TailscaleIPs": ["100.101.102.103", "fd7a:115c:a1e0::1"],
            "Self": {
                "DNSName": "pc.example.test.",
                "UserID": OWNER,
                "TailscaleIPs": ["fd7a:115c:a1e0::1", "100.101.102.103"]
            },
            "User": { "42": { "ID": OWNER, "LoginName": "owner@example.test", "DisplayName": "Owner" } }
        })
    }

    /// `tailscale whois --json` for [`PHONE`], a phone of [`OWNER`]'s.
    fn owners_phone() -> Value {
        json!({
            "Node": {
                "ID": 7,
                "StableID": "nFixture",
                "Name": "phone.example.test.",
                "User": OWNER,
                "Addresses": ["100.101.102.104/32", "fd7a:115c:a1e0::2/128"],
                "AllowedIPs": ["100.101.102.104/32", "fd7a:115c:a1e0::2/128"]
            },
            "UserProfile": { "ID": OWNER, "LoginName": "owner@example.test", "DisplayName": "Owner" },
            "CapMap": {}
        })
    }

    #[test]
    fn only_addresses_tailscale_assigns_its_nodes_are_tailnet_seats() {
        for taken in [
            "100.64.0.1",
            "100.101.102.103",
            "100.115.91.255",
            "100.115.94.0",
            "100.127.255.254",
        ] {
            assert!(assigned(taken.parse().expect("v4")), "{taken}");
        }
        for refused in [
            "100.63.255.255",
            "100.128.0.1",
            "100.115.92.1",
            "100.115.93.254",
            "100.100.100.100",
            "10.0.0.2",
            "172.16.0.1",
            "192.168.1.20",
            "169.254.169.254",
            "127.0.0.1",
            "0.0.0.0",
            "203.0.113.5",
            "255.255.255.255",
        ] {
            assert!(!assigned(refused.parse().expect("v4")), "{refused}");
        }
        assert_eq!(peer("100.101.102.104".parse().expect("ip")), Some(PHONE));
        assert_eq!(
            peer("::ffff:100.101.102.104".parse().expect("ip")),
            Some(PHONE),
            "a mapped address is the address it maps"
        );
        for refused in ["fd7a:115c:a1e0::2", "192.168.1.20", "100.100.100.100"] {
            assert_eq!(peer(refused.parse().expect("ip")), None, "{refused}");
        }
    }

    #[test]
    fn this_machine_is_on_the_tailnet_only_running_untagged_and_owned() {
        assert_eq!(
            of_status(&running()),
            Some(Own {
                ip: Ipv4Addr::new(100, 101, 102, 103),
                owner: OWNER,
            })
        );
        let changed = |change: &dyn Fn(&mut Value)| {
            let mut status = running();
            change(&mut status);
            of_status(&status)
        };
        for (what, refused) in [
            (
                "stopped",
                changed(&|s: &mut Value| s["BackendState"] = json!("Stopped")),
            ),
            (
                "needs a login",
                changed(&|s: &mut Value| s["BackendState"] = json!("NeedsLogin")),
            ),
            (
                "tagged",
                changed(&|s: &mut Value| s["Self"]["Tags"] = json!(["tag:server"])),
            ),
            (
                "tags of another shape",
                changed(&|s: &mut Value| s["Self"]["Tags"] = json!("tag:server")),
            ),
            (
                "no owner",
                changed(&|s: &mut Value| s["Self"]["UserID"] = Value::Null),
            ),
            (
                "an owner by name",
                changed(&|s: &mut Value| s["Self"]["UserID"] = json!("42")),
            ),
            (
                "owner zero",
                changed(&|s: &mut Value| s["Self"]["UserID"] = json!(0)),
            ),
            (
                "no profile",
                changed(&|s: &mut Value| s["User"] = json!({})),
            ),
            (
                "another profile",
                changed(&|s: &mut Value| s["User"]["42"]["ID"] = json!(43)),
            ),
            (
                "no login",
                changed(&|s: &mut Value| s["User"]["42"]["LoginName"] = json!("")),
            ),
            (
                "IPv6 only",
                changed(&|s: &mut Value| s["Self"]["TailscaleIPs"] = json!(["fd7a:115c:a1e0::1"])),
            ),
            (
                "a LAN address",
                changed(&|s: &mut Value| s["Self"]["TailscaleIPs"] = json!(["192.168.1.20"])),
            ),
            (
                "ChromeOS's range",
                changed(&|s: &mut Value| s["Self"]["TailscaleIPs"] = json!(["100.115.92.5"])),
            ),
            (
                "no self",
                changed(&|s: &mut Value| {
                    s.as_object_mut().expect("object").remove("Self");
                }),
            ),
        ] {
            assert_eq!(refused, None, "{what}");
        }
        assert_eq!(
            changed(&|s: &mut Value| s["Self"]["TailscaleIPs"] =
                json!(["100.101.102.013", "100.101.102.105"])),
            Some(Own {
                ip: Ipv4Addr::new(100, 101, 102, 105),
                owner: OWNER,
            }),
            "an address not written canonically was taken"
        );
        assert_eq!(
            changed(&|s: &mut Value| s["Self"]["Tags"] = json!([])),
            of_status(&running()),
            "an empty list of tags is no tag"
        );
    }

    #[test]
    fn a_peer_is_vouched_for_only_as_its_owners_own_untagged_device() {
        assert!(vouches(&owners_phone(), PHONE, OWNER));
        assert!(
            !vouches(&owners_phone(), PHONE, 43),
            "another owner's machine took this phone"
        );
        assert!(
            !vouches(&owners_phone(), Ipv4Addr::new(100, 101, 102, 105), OWNER),
            "a node that does not hold the peer's address"
        );
        let changed = |change: &dyn Fn(&mut Value)| {
            let mut said = owners_phone();
            change(&mut said);
            vouches(&said, PHONE, OWNER)
        };
        for (what, refused) in [
            (
                "tagged",
                changed(&|w: &mut Value| w["Node"]["Tags"] = json!(["tag:phone"])),
            ),
            (
                "tags of another shape",
                changed(&|w: &mut Value| w["Node"]["Tags"] = json!({ "tag": "phone" })),
            ),
            (
                "another user's",
                changed(&|w: &mut Value| {
                    w["Node"]["User"] = json!(7);
                    w["UserProfile"]["ID"] = json!(7);
                }),
            ),
            (
                "a profile of another user",
                changed(&|w: &mut Value| w["UserProfile"]["ID"] = json!(7)),
            ),
            (
                "a user by name",
                changed(&|w: &mut Value| w["Node"]["User"] = json!("42")),
            ),
            (
                "shared in",
                changed(&|w: &mut Value| w["Node"]["Sharer"] = json!(7)),
            ),
            (
                "a router",
                changed(&|w: &mut Value| {
                    w["Node"]["AllowedIPs"] = json!(["100.101.102.104/32", "192.168.1.0/24"]);
                }),
            ),
            (
                "an exit node",
                changed(&|w: &mut Value| {
                    w["Node"]["AllowedIPs"] = json!(["100.101.102.104/32", "0.0.0.0/0", "::/0"]);
                }),
            ),
            (
                "addresses of another shape",
                changed(&|w: &mut Value| w["Node"]["Addresses"] = json!("100.101.102.104/32")),
            ),
            (
                "no addresses",
                changed(&|w: &mut Value| {
                    w["Node"].as_object_mut().expect("node").remove("Addresses");
                }),
            ),
            (
                "no node",
                changed(&|w: &mut Value| {
                    w.as_object_mut().expect("whois").remove("Node");
                }),
            ),
            (
                "no profile",
                changed(&|w: &mut Value| {
                    w.as_object_mut().expect("whois").remove("UserProfile");
                }),
            ),
            (
                "an address beside it",
                changed(&|w: &mut Value| w["Node"]["Addresses"] = json!(["100.101.102.104/24"])),
            ),
        ] {
            assert!(!refused, "{what} was vouched for");
        }
        assert!(
            changed(&|w: &mut Value| w["Node"]["Sharer"] = json!(0)),
            "a zero sharer is no sharer"
        );
        assert!(
            changed(&|w: &mut Value| {
                w["Node"]
                    .as_object_mut()
                    .expect("node")
                    .remove("AllowedIPs");
            }),
            "a node with no routes listed routes nothing"
        );
        assert!(!vouches(&json!({}), PHONE, OWNER));
        assert!(!vouches(&Value::Null, PHONE, OWNER));
    }
}
