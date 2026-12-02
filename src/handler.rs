pub fn handle_request<R: lsp_types::request::Request>(
    request: &mut lsp_server::Request,
    handler: impl FnOnce(R::Params) -> R::Params,
) {
    if request.method != R::METHOD {
        return;
    }
    if let Ok((id, params)) = request.clone().extract::<R::Params>(R::METHOD) {
        let params = handler(params);
        *request = lsp_server::Request::new(id, std::mem::take(&mut request.method), params);
    }
}

pub fn handle_response<R: lsp_types::request::Request>(
    request: &lsp_server::Request,
    response: &mut lsp_server::Response,
    handler: impl FnOnce(R::Params, R::Result) -> R::Result,
) {
    if request.method != R::METHOD {
        return;
    }
    assert_eq!(request.id, response.id);
    if let Ok((id, request_params)) = request.clone().extract::<R::Params>(R::METHOD)
        && let Ok(value) = response.response_result.clone()
        && let Ok(result) = serde_json::from_value(value)
    {
        let result = handler(request_params, result);
        *response = lsp_server::Response::new_ok(id, result);
    }
}

pub fn handle_notification<N: lsp_types::notification::Notification>(
    notification: &mut lsp_server::Notification,
    handler: impl FnOnce(N::Params) -> N::Params,
) {
    if notification.method != N::METHOD {
        return;
    }
    if let Ok(params) = notification.clone().extract::<N::Params>(N::METHOD) {
        let params = handler(params);
        *notification =
            lsp_server::Notification::new(std::mem::take(&mut notification.method), params);
    }
}
