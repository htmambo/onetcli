use super::*;

impl HomePage {
    pub(crate) fn open_port_forwarding(
        &mut self,
        connection: StoredConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let connection_name = connection.name.clone();
        let Some(connection_id) = connection.id else {
            window.push_notification(
                t!(
                    "Home.port_forwarding_failed",
                    name = connection_name,
                    error = "missing connection id".to_string()
                )
                .to_string(),
                cx,
            );
            return;
        };
        let params = match connection.to_port_forwarding_params() {
            Ok(params) => params,
            Err(error) => {
                window.push_notification(
                    t!(
                        "Home.port_forwarding_failed",
                        name = connection_name,
                        error = error.to_string()
                    )
                    .to_string(),
                    cx,
                );
                return;
            }
        };
        let Some(ssh_connection) = self
            .connections
            .iter()
            .find(|conn| conn.id == Some(params.ssh_connection_id))
            .cloned()
        else {
            window.push_notification(t!("Home.port_forwarding_missing_ssh").to_string(), cx);
            return;
        };

        enum StartRequest {
            Local(LocalForwardingRequest),
            Dynamic(DynamicForwardingRequest),
        }

        let request = match params.kind {
            one_core::storage::PortForwardingKind::Local => {
                build_local_forwarding_request(&connection, &ssh_connection)
                    .map(StartRequest::Local)
            }
            one_core::storage::PortForwardingKind::Dynamic => {
                build_dynamic_forwarding_request(&connection, &ssh_connection)
                    .map(StartRequest::Dynamic)
            }
        };
        let request = match request {
            Ok(request) => request,
            Err(error) => {
                window.push_notification(
                    t!(
                        "Home.port_forwarding_failed",
                        name = connection_name,
                        error = error.to_string()
                    )
                    .to_string(),
                    cx,
                );
                return;
            }
        };

        let runtime = std::sync::Arc::clone(&self.port_forwarding_runtime);
        cx.spawn(async move |_this, cx: &mut AsyncApp| {
            let result = {
                let mut runtime = runtime.lock().await;
                match request {
                    StartRequest::Local(request) => {
                        runtime.start_local(connection_id, request).await
                    }
                    StartRequest::Dynamic(request) => {
                        runtime.start_dynamic(connection_id, request).await
                    }
                }
            };
            if result.is_ok() {
                let _ = cx.update(|cx| {
                    cx.global_mut::<ActiveConnections>().add(connection_id);
                });
            }
            let message = match result {
                Ok(local_addr) => t!(
                    "Home.port_forwarding_started",
                    name = connection_name,
                    addr = local_addr.to_string()
                )
                .to_string(),
                Err(error) => t!(
                    "Home.port_forwarding_failed",
                    name = connection_name,
                    error = error.to_string()
                )
                .to_string(),
            };
            let _ = cx.update(|cx| {
                if let Some(window_id) = cx.active_window() {
                    let _ = cx.update_window(window_id, |_, window, cx| {
                        window.push_notification(message.clone(), cx);
                    });
                }
            });
        })
        .detach();
    }
}
