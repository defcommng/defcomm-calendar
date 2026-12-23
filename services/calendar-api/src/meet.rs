use crate::{AppState, errors::ApiError};
use serde_json::{Value, json};

pub async fn create_room(state: &AppState, title: &str) -> Result<(String, String), ApiError> {
    let base = state.config.meet_base_url.as_deref().ok_or_else(|| {
        ApiError::new(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "MEET_INTEGRATION_NOT_CONFIGURED",
            "DefComm Meet integration is not configured on this Calendar deployment",
        )
    })?;
    let token = state
        .config
        .meet_management_token
        .as_deref()
        .ok_or_else(|| {
            ApiError::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "MEET_INTEGRATION_NOT_CONFIGURED",
                "DefComm Meet management credentials are not configured",
            )
        })?;
    let url = format!("{}/rooms", base.trim_end_matches('/'));
    let response = state
        .http
        .post(url)
        .bearer_auth(token)
        .json(&json!({"name": title, "is_private": true}))
        .send()
        .await
        .map_err(|_| {
            ApiError::new(
                axum::http::StatusCode::BAD_GATEWAY,
                "MEET_ROOM_CREATION_FAILED",
                "DefComm Meet could not be reached",
            )
        })?;
    if !response.status().is_success() {
        return Err(ApiError::new(
            axum::http::StatusCode::BAD_GATEWAY,
            "MEET_ROOM_CREATION_FAILED",
            "DefComm Meet rejected room creation",
        ));
    }
    let body: Value = response.json().await.map_err(|_| {
        ApiError::new(
            axum::http::StatusCode::BAD_GATEWAY,
            "MEET_ROOM_CREATION_FAILED",
            "DefComm Meet returned an invalid response",
        )
    })?;
    let code = body
        .pointer("/data/room_code")
        .or_else(|| body.get("room_code"))
        .or_else(|| body.pointer("/data/roomCode"))
        .or_else(|| body.get("roomCode"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ApiError::new(
                axum::http::StatusCode::BAD_GATEWAY,
                "MEET_ROOM_CREATION_FAILED",
                "DefComm Meet did not return a room code",
            )
        })?;
    let join_url = format!(
        "{}/{}",
        state.config.meet_join_base_url.trim_end_matches('/'),
        code
    );
    Ok(("defcomm_meet".into(), join_url))
}
