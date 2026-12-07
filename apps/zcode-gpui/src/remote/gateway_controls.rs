//! Settings › Phone controls for the desktop gateway: turning the listener
//! on and off, allowing Tailscale, issuing pairing links and revoking the
//! paired phone.

use crate::app::store::AppState;
use crate::remote::handshake::DEFAULT_PORT;
use futures::StreamExt;
use gpui::Context;
use std::net::{Ipv4Addr, SocketAddr};

impl AppState {
    /// Desktop startup: listen again if the user left it enabled.
    pub(crate) fn init_phone_gateway(&mut self, cx: &mut Context<Self>) {
        if self.phone.enabled()
            && let Err(error) = self.start_phone_listener(cx)
        {
            self.phone.error = Some(error);
        }
    }

    pub(crate) fn set_phone_gateway_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let saved = self
            .phone
            .store
            .lock()
            .map_err(|_| "pairing store unavailable".to_string())
            .and_then(|mut s| {
                if !enabled {
                    s.clear_pending();
                }
                s.set_enabled(enabled)
            });
        self.phone.error = saved.err();
        if enabled {
            if let Err(error) = self.start_phone_listener(cx) {
                self.phone.error = Some(error);
            }
        } else {
            self.phone.listener = None;
            self.phone.link = None;
            self.close_all_phone_sockets();
        }
        cx.notify();
    }

    fn start_phone_listener(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if self.phone.listener.is_some() {
            return Ok(());
        }
        let data_root = crate::shared::data_paths::paths().data_root();
        let identity = crate::remote::tls::TlsIdentity::desktop(&data_root)?;
        let config = identity.server_config()?;
        // All interfaces: the listener drops sockets that did not arrive on
        // an allowed route (LAN, or Tailscale when allowed) before TLS, and
        // keeps working when Wi-Fi changes or Tailscale starts later.
        let bind = SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), DEFAULT_PORT);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let handle = crate::remote::listener::start(bind, config, self.phone.store.clone(), tx)
            .map_err(|e| format!("could not listen on port {DEFAULT_PORT}: {e}"))?;
        self.phone.fingerprint = Some(identity.fingerprint);
        self.phone.listener = Some(handle);
        self.phone.error = None;
        self.push_log(format!(
            "phone gateway listening on port {DEFAULT_PORT} ({})",
            self.phone.routes().join(", ")
        ));
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                let alive = this
                    .update(cx, |state, cx| state.handle_gateway_event(event, cx))
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
        Ok(())
    }

    /// Turning Tailscale off closes the phone sockets that came over it.
    /// Either way the outstanding pairing link lists the wrong routes, so it
    /// stops working.
    pub(crate) fn set_phone_allow_tailscale(&mut self, allow: bool, cx: &mut Context<Self>) {
        let saved = self
            .phone
            .store
            .lock()
            .map_err(|_| "pairing store unavailable".to_string())
            .and_then(|mut s| {
                s.clear_pending();
                s.set_allow_tailscale(allow)
            });
        self.phone.error = saved.err();
        self.phone.link = None;
        if !allow {
            self.close_tailnet_phone_sockets();
        }
        cx.notify();
    }

    /// A fresh single-use pairing link (5 minutes). Never logged.
    pub(crate) fn new_phone_pairing_link(&mut self, cx: &mut Context<Self>) {
        let (Some(addr), Some(fingerprint)) =
            (self.phone.address(), self.phone.fingerprint.clone())
        else {
            return;
        };
        let routes = self.phone.routes();
        let Some(host) = routes.first().cloned() else {
            self.phone.error = Some(
                "no local network address found; is this computer on Wi-Fi or Ethernet?".into(),
            );
            cx.notify();
            return;
        };
        let Ok(token) = self
            .phone
            .store
            .lock()
            .map(|mut s| s.issue_pairing_token(std::time::Instant::now()))
        else {
            return;
        };
        let link = crate::remote::link::PairLink {
            host,
            port: addr.port(),
            fingerprint,
            token,
            routes,
        };
        self.phone.link = Some(link.to_url());
        self.phone.error = None;
        cx.notify();
    }

    pub(crate) fn revoke_phone(&mut self, cx: &mut Context<Self>) {
        let revoked = self
            .phone
            .store
            .lock()
            .map_err(|_| "pairing store unavailable".to_string())
            .and_then(|mut s| s.revoke());
        self.phone.error = revoked.err();
        self.phone.link = None;
        self.close_all_phone_sockets();
        cx.notify();
    }
}
