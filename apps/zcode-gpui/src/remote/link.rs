//! `zcode-gpui://pair?host=…&port=…&fp=…&t=…&routes=…`: what the desktop's
//! QR code encodes and the phone opens. The fingerprint is the lowercase hex
//! SHA-256 of the desktop's TLS certificate. `routes` lists the desktop's
//! addresses (LAN first, then Tailscale); `host` is the first one, kept for
//! older phones. A link without `routes` means `[host]`.

/// Most routes a link may carry.
const MAX_ROUTES: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PairLink {
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub token: String,
    /// Never empty after `parse`.
    pub routes: Vec<String>,
}

impl PairLink {
    pub(crate) fn to_url(&self) -> String {
        let mut url = url::Url::parse("zcode-gpui://pair").expect("static url");
        url.query_pairs_mut()
            .append_pair("host", &self.host)
            .append_pair("port", &self.port.to_string())
            .append_pair("fp", &self.fingerprint)
            .append_pair("t", &self.token);
        if !self.routes.is_empty() {
            url.query_pairs_mut()
                .append_pair("routes", &self.routes.join(","));
        }
        url.into()
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        let url = url::Url::parse(text.trim()).ok()?;
        if url.scheme() != "zcode-gpui" || url.host_str() != Some("pair") {
            return None;
        }
        let get = |key: &str| {
            url.query_pairs()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.into_owned())
                .filter(|v| !v.is_empty())
        };
        let fingerprint = get("fp")?.to_ascii_lowercase();
        if fingerprint.len() != 64 || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        // Repeated `routes=` and comma lists are both accepted; at most
        // `MAX_ROUTES`, so a crafted link cannot make the phone dial forever.
        let mut routes: Vec<String> = Vec::new();
        for (key, value) in url.query_pairs() {
            if key != "routes" {
                continue;
            }
            for route in value.split(',').map(str::trim).filter(|r| !r.is_empty()) {
                if routes.len() < MAX_ROUTES && !routes.iter().any(|known| known == route) {
                    routes.push(route.to_string());
                }
            }
        }
        let host = get("host").or_else(|| routes.first().cloned())?;
        if routes.is_empty() {
            routes.push(host.clone());
        }
        Some(Self {
            host,
            port: get("port")?.parse().ok()?,
            fingerprint,
            token: get("t")?,
            routes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PairLink {
        PairLink {
            host: "192.168.1.20".into(),
            port: 47821,
            fingerprint: "ab".repeat(32),
            token: "tok_-en".into(),
            routes: vec!["192.168.1.20".into(), "100.101.102.103".into()],
        }
    }

    #[test]
    fn round_trips_with_routes() {
        let link = sample();
        let url = link.to_url();
        assert!(url.starts_with("zcode-gpui://pair?host=192.168.1.20&port=47821&fp="));
        assert!(
            url.ends_with("&routes=192.168.1.20%2C100.101.102.103"),
            "{url}"
        );
        assert_eq!(PairLink::parse(&url), Some(link));
    }

    #[test]
    fn a_link_without_routes_uses_host() {
        let url = format!(
            "zcode-gpui://pair?host=192.168.1.20&port=47821&fp={}&t=x",
            "ab".repeat(32)
        );
        let link = PairLink::parse(&url).unwrap();
        assert_eq!(link.routes, vec!["192.168.1.20".to_string()]);
    }

    #[test]
    fn repeated_routes_are_merged_in_order() {
        let url = format!(
            "zcode-gpui://pair?port=1&fp={}&t=x&routes=a,b&routes=b,c",
            "ab".repeat(32)
        );
        let link = PairLink::parse(&url).unwrap();
        assert_eq!(link.routes, vec!["a", "b", "c"]);
        assert_eq!(link.host, "a", "host defaults to the first route");
    }

    #[test]
    fn routes_are_capped() {
        let many: Vec<String> = (0..20).map(|i| format!("10.0.0.{i}")).collect();
        let url = format!(
            "zcode-gpui://pair?port=1&fp={}&t=x&routes={}",
            "ab".repeat(32),
            many.join(",")
        );
        assert_eq!(PairLink::parse(&url).unwrap().routes, many[..MAX_ROUTES]);
    }

    #[test]
    fn rejects_other_links_and_bad_fingerprints() {
        assert_eq!(PairLink::parse("https://pair?host=a&port=1&fp=x&t=y"), None);
        let mut link = sample();
        link.fingerprint = "zz".repeat(32);
        assert_eq!(PairLink::parse(&link.to_url()), None);
        let url = sample().to_url().replace("port=47821", "port=nope");
        assert_eq!(PairLink::parse(&url), None);
    }
}
