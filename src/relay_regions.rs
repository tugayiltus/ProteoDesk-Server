//! Prefers the relays of the region of the target, then of the caller (ADR-0020).
use hbb_common::{anyhow::Context, bail, ResultType};
use ipnetwork::IpNetwork;
use serde_derive::Deserialize;
use std::{collections::HashSet, net::IpAddr};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    regions: Vec<Region>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Region {
    name: String,
    networks: Vec<String>,
    relays: Vec<String>,
}

/// Each network with the relays of its region.
#[derive(Clone, Debug, Default)]
pub(crate) struct RelayRegions(Vec<(IpNetwork, Vec<String>)>);

impl RelayRegions {
    pub fn load(path: &str, relay_servers: &[String]) -> ResultType<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Cannot read the relay regions {path}"))?;
        Self::parse(&text, relay_servers).with_context(|| format!("Invalid relay regions {path}"))
    }

    fn parse(text: &str, relay_servers: &[String]) -> ResultType<Self> {
        let config: Config = serde_json::from_str(text)?;
        let mut seen = HashSet::new();
        let mut networks = Vec::new();
        for Region {
            name,
            networks: own,
            relays,
        } in config.regions
        {
            if own.is_empty() || relays.is_empty() {
                bail!("region {name:?} needs networks and relays");
            }
            // Only the relays of the option are checked, another one would never count as reachable.
            if let Some(relay) = relays.iter().find(|it| !relay_servers.contains(it)) {
                bail!("relay {relay:?} of region {name:?} is not in relay-servers");
            }
            for text in own {
                let network: IpNetwork = text
                    .parse()
                    .with_context(|| format!("network {text:?} of region {name:?}"))?;
                if !seen.insert((network.network(), network.prefix())) {
                    bail!("network {text:?} is listed twice");
                }
                networks.push((network, relays.clone()));
            }
        }
        Ok(Self(networks))
    }

    pub fn networks(&self) -> usize {
        self.0.len()
    }

    /// The reachable relays to choose from. Empty only when none is reachable.
    pub fn candidates<'a>(
        &self,
        reachable: &'a [String],
        caller: IpAddr,
        target: IpAddr,
    ) -> Vec<&'a String> {
        for ip in [target, caller] {
            let own = self.relays_of(ip);
            let found: Vec<_> = reachable.iter().filter(|it| own.contains(it)).collect();
            if !found.is_empty() {
                return found;
            }
        }
        reachable.iter().collect()
    }

    fn relays_of(&self, ip: IpAddr) -> &[String] {
        // A socket for both families gives IPv4 addresses as ::ffff:a.b.c.d.
        let ip = ip.to_canonical();
        self.0
            .iter()
            .filter(|(network, _)| network.contains(ip))
            .max_by_key(|(network, _)| network.prefix())
            .map_or(&[], |(_, relays)| relays)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGIONS: &str = r#"{ "regions": [
        { "name": "wide", "networks": ["10.0.0.0/8", "2001:db8::/32"], "relays": ["a", "b"] },
        { "name": "narrow", "networks": ["10.1.0.0/16"], "relays": ["c"] }
    ] }"#;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|it| it.to_string()).collect()
    }

    fn chosen(reachable: &[&str], caller: &str, target: &str) -> Vec<String> {
        RelayRegions::parse(REGIONS, &names(&["a", "b", "c", "d"]))
            .unwrap()
            .candidates(
                &names(reachable),
                caller.parse().unwrap(),
                target.parse().unwrap(),
            )
            .into_iter()
            .cloned()
            .collect()
    }

    #[test]
    fn the_region_of_the_target_goes_first() {
        let all = ["a", "b", "c", "d"];
        assert_eq!(chosen(&all, "10.1.0.1", "10.2.0.1"), ["a", "b"]);
        assert_eq!(chosen(&all, "10.2.0.1", "10.1.0.1"), ["c"]);
        assert_eq!(chosen(&all, "10.1.0.1", "192.0.2.1"), ["c"]);
        assert_eq!(chosen(&all, "192.0.2.1", "192.0.2.2"), all);
        assert_eq!(chosen(&all, "192.0.2.1", "2001:db8::1"), ["a", "b"]);
        assert_eq!(chosen(&all, "192.0.2.1", "::ffff:10.1.0.1"), ["c"]);
    }

    #[test]
    fn an_unreachable_relay_is_left_out() {
        assert_eq!(chosen(&["b", "c", "d"], "10.1.0.1", "10.2.0.1"), ["b"]);
        assert_eq!(chosen(&["c", "d"], "10.1.0.1", "10.2.0.1"), ["c"]);
        assert_eq!(chosen(&["a", "d"], "192.0.2.1", "10.1.0.1"), ["a", "d"]);
        assert!(chosen(&[], "10.1.0.1", "10.2.0.1").is_empty());
    }

    #[test]
    fn a_wrong_file_is_refused() {
        let region = |networks: &str, relays: &str| {
            format!(
                r#"{{ "regions": [{{ "name": "x", "networks": [{networks}], "relays": [{relays}] }}] }}"#
            )
        };
        let known = names(&["a"]);
        assert!(RelayRegions::parse(&region(r#""10.0.0.0/8""#, r#""a""#), &known).is_ok());
        for (text, reason) in [
            (region("", r#""a""#), "needs networks and relays"),
            (region(r#""10.0.0.0/8""#, ""), "needs networks and relays"),
            (region(r#""10.0.0.0/8""#, r#""z""#), "not in relay-servers"),
            (region(r#""10.0.0.0/33""#, r#""a""#), "10.0.0.0/33"),
            (
                region(r#""10.0.0.0/8", "10.9.9.9/8""#, r#""a""#),
                "listed twice",
            ),
            (r#"{ "regions": [], "region": [] }"#.into(), "unknown field"),
            ("".into(), "EOF"),
        ] {
            let error = format!("{:#}", RelayRegions::parse(&text, &known).unwrap_err());
            assert!(error.contains(reason), "{text}: {error}");
        }
    }
}
