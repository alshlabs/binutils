pub async fn api_healthy_live_get(
  _req: uhttp::Request,
  res: uhttp::Response,
  (): (),
) -> uhttp::HandlerResult {
  res
    .status(uhttp::StatusCode::OK)
    .json(serde_json::json!({ "status": "healthy" }))
}
