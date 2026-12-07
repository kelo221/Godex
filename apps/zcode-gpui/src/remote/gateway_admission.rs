//! Gateway socket lifecycle: admitting a listener's `Authed` socket against
//! the current pairing generation and Tailscale setting, and closing phone
//! sockets with the CLI state they held.

use super::PhoneConn;
use crate::app::store::AppState;
use crate::remote::handshake::DesktopReply;
use crate::remote::listener::GatewayEvent;
use gpui::Context;

impl AppState {
    pub(in crate::remote) fn handle_gateway_event(
        &mut self,
        event: GatewayEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            GatewayEvent::Authed {
                conn,
                outbound,
                device,
                generation,
                via_tailnet,
            } => {
                // The listener admitted this socket under the store's lock,
                // but the gateway may have changed since (switched off,
                // re-paired, revoked, Tailscale disallowed). Dropping
                // `outbound` closes the socket.
                let (current, allow_tailscale) = self
                    .phone
                    .store
                    .lock()
                    .map(|s| (s.device_generation, s.file.allow_tailscale))
                    .unwrap_or((u64::MAX, false));
                if self.phone.listener.is_none()
                    || generation != current
                    || (via_tailnet && !allow_tailscale)
                {
                    return;
                }
                // A newer pairing kicks every socket of the older phone.
                let stale: Vec<u64> = self
                    .phone
                    .conns
                    .iter()
                    .filter(|(_, c)| c.generation != generation)
                    .map(|(id, _)| *id)
                    .collect();
                for old in stale {
                    self.close_phone_socket(old);
                }
                let list = DesktopReply::Workspaces {
                    workspaces: self.remote_workspace_list(),
                }
                .line();
                if outbound.send(list) {
                    self.phone.conns.insert(
                        conn,
                        PhoneConn {
                            outbound,
                            open: None,
                            generation,
                            via_tailnet,
                        },
                    );
                    self.push_log(format!("phone connected: {device}"));
                }
            }
            GatewayEvent::Line { conn, line } => self.handle_phone_line(conn, line, cx),
            GatewayEvent::Closed { conn } => self.close_phone_socket(conn),
        }
        cx.notify();
    }

    /// Close one phone socket and release what it held on the CLI.
    pub(super) fn close_phone_socket(&mut self, conn: u64) {
        self.phone
            .catalog_waiters
            .retain(|(waiter, _, _)| *waiter != conn);
        let Some(c) = self.phone.conns.remove(&conn) else {
            return;
        };
        let Some(open) = c.open else {
            return;
        };
        let (lines, subs) = open.scope.close();
        self.phone
            .retired
            .entry(open.ws_key.clone())
            .or_default()
            .extend(subs);
        if let Some(ws) = self.ws_mut(&open.ws_key)
            && ws.inbound.is_some()
        {
            for line in lines {
                ws.send_line(line);
            }
        }
    }

    /// The workspace's CLI is gone (exit, restart or idle unload): its phone
    /// sockets close, and the phones reconnect and subscribe afresh.
    pub(crate) fn close_phone_sockets_for(&mut self, ws_key: &str) {
        self.phone
            .conns
            .retain(|_, c| c.open.as_ref().is_none_or(|o| o.ws_key != ws_key));
        self.phone.retired.remove(ws_key);
    }

    pub(in crate::remote) fn close_all_phone_sockets(&mut self) {
        let conns: Vec<u64> = self.phone.conns.keys().copied().collect();
        for conn in conns {
            self.close_phone_socket(conn);
        }
    }

    pub(in crate::remote) fn close_tailnet_phone_sockets(&mut self) {
        let conns: Vec<u64> = self
            .phone
            .conns
            .iter()
            .filter(|(_, c)| c.via_tailnet)
            .map(|(id, _)| *id)
            .collect();
        for conn in conns {
            self.close_phone_socket(conn);
        }
    }
}
