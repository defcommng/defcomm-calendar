use crate::{
    AppState,
    auth::{AuthKind, Identity},
};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Debug)]
pub struct MeetingFailure {
    /// `true` means the Meeting Server may have created the room but Calendar
    /// did not receive a definitive response. Do not create another room.
    pub uncertain: bool,
    pub message: &'static str,
}

#[derive(Clone, Debug)]
pub struct MeetingRoom {
    pub id: Option<Uuid>,
    pub code: String,
    pub join_url: String,
}

fn meeting_room_name(title: &str) -> String {
    let normalized = title
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    normalized.chars().take(120).collect::<String>()
}

fn valid_room_code(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| part.len() == 4 && part.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

fn parse_room(value: &Value, join_base: &str) -> Option<MeetingRoom> {
    let code = value
        .pointer("/data/room_code")
        .or_else(|| value.get("room_code"))
        .or_else(|| value.pointer("/data/roomCode"))
        .or_else(|| value.get("roomCode"))
        .and_then(Value::as_str)
        .map(str::trim)?;
    if !valid_room_code(code) {
        return None;
    }
    let id = value
        .pointer("/data/id")
        .or_else(|| value.get("id"))
        .and_then(Value::as_str)
        .and_then(|raw| Uuid::parse_str(raw).ok());
    Some(MeetingRoom {
        id,
        code: code.to_owned(),
        join_url: format!("{}/join?roomCode={}", join_base.trim_end_matches('/'), code),
    })
}

/// Searches only the authenticated organizer's own room list for an exact
/// Calendar event marker. This is safe recovery after an ambiguous POST result;
/// it never issues a second create request.
async fn find_created_room(
    state: &AppState,
    token: &str,
    marker: &str,
) -> Result<Option<MeetingRoom>, ()> {
    let url = format!(
        "{}/me/rooms",
        state.config.meet_base_url.trim_end_matches('/')
    );
    let response = state
        .http
        .get(url)
        .bearer_auth(token)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|_| ())?;
    if !response.status().is_success() {
        return Err(());
    }
    let body: Value = response.json().await.map_err(|_| ())?;
    let list = if body.is_array() {
        body.as_array()
    } else {
        body.get("data").and_then(Value::as_array)
    }
    .ok_or(())?;
    let mut matches = list.iter().filter(|room| {
        room.get("description")
            .and_then(Value::as_str)
            .is_some_and(|description| description.lines().any(|line| line.trim() == marker))
    });
    let Some(first) = matches.next() else {
        return Ok(None);
    };
    // Multiple exact matches indicate a previous duplicate/ambiguous state.
    // Refuse to choose one silently.
    if matches.next().is_some() {
        return Err(());
    }
    let id = first
        .get("id")
        .and_then(Value::as_str)
        .and_then(|raw| Uuid::parse_str(raw).ok());
    let code = first
        .get("room_code")
        .and_then(Value::as_str)
        .or_else(|| first.get("roomCode").and_then(Value::as_str))
        .map(str::trim)
        .ok_or(())?;
    if !valid_room_code(code) {
        return Err(());
    }
    Ok(Some(MeetingRoom {
        id,
        code: code.to_owned(),
        join_url: format!(
            "{}/join?roomCode={}",
            state.config.meet_join_base_url.trim_end_matches('/'),
            code
        ),
    }))
}

/// Reconciles an existing room by its unique Calendar event marker. This method
/// never creates a room; it is safe to call after a timeout or database write
/// failure following remote room creation.
pub async fn reconcile_room(
    state: &AppState,
    identity: &Identity,
    event_id: Uuid,
) -> Result<Option<MeetingRoom>, MeetingFailure> {
    if identity.kind != AuthKind::Defcomm {
        return Err(MeetingFailure {
            uncertain: false,
            message: "Meeting reconciliation requires a verified DefComm account.",
        });
    }
    let token = identity
        .upstream_access_token
        .as_deref()
        .ok_or(MeetingFailure {
            uncertain: false,
            message: "The verified DefComm account session is unavailable. Please sign in again.",
        })?;
    let marker = format!("[defcomm-calendar-event:{event_id}]");
    find_created_room(state, token, &marker).await.map_err(|_| MeetingFailure {
        uncertain: true,
        message: "The Meeting Server room list could not be checked. No new room was created; please retry reconciliation later.",
    })
}

/// Read the Meeting Server's own customer subscription before Calendar commits
/// an event with a requested meeting. The Meeting Server remains authoritative:
/// POST /rooms performs its normal entitlement enforcement again.
pub async fn require_active_subscription(
    state: &AppState,
    identity: &Identity,
) -> Result<(), MeetingFailure> {
    if identity.kind != AuthKind::Defcomm {
        return Err(MeetingFailure {
            uncertain: false,
            message: "A verified DefComm account is required to check meeting subscription access.",
        });
    }
    let token = identity.upstream_access_token.as_deref().ok_or(MeetingFailure { uncertain: false, message: "Your DefComm session is unavailable. Sign in again before creating a meeting." })?;
    let url = format!(
        "{}/billing/subscription",
        state.config.meet_base_url.trim_end_matches('/')
    );
    let response = state.http.get(url).bearer_auth(token).header("Accept", "application/json").send().await
        .map_err(|_| MeetingFailure { uncertain: true, message: "Calendar could not check your DefComm Meeting subscription. No event was created; please try again." })?;
    if !response.status().is_success() {
        return Err(MeetingFailure {
            uncertain: response.status().is_server_error() || response.status().is_redirection(),
            message: "DefComm Meeting could not confirm an active subscription. No event was created; check your Meeting account and try again.",
        });
    }
    let body: Value = response.json().await.map_err(|_| MeetingFailure { uncertain: true, message: "DefComm Meeting returned an unreadable subscription response. No event was created." })?;
    let sub = body.get("subscription").filter(|v| !v.is_null());
    let Some(sub) = sub else {
        return Err(MeetingFailure {
            uncertain: false,
            message: "An active DefComm Meeting subscription or trial is required before creating an event with a meeting link.",
        });
    };
    let status = sub.get("status").and_then(Value::as_str).unwrap_or("");
    let now = chrono::Utc::now();
    let parse_time = |key: &str| {
        sub.get(key)
            .and_then(Value::as_str)
            .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
            .map(|v| v.with_timezone(&chrono::Utc))
    };
    let entitled = match status {
        "trialing" => parse_time("trial_ends_at").is_some_and(|end| end > now),
        "active" => parse_time("current_period_ends_at").map_or(true, |end| end > now),
        "past_due" => parse_time("grace_ends_at").is_some_and(|end| end > now),
        _ => false,
    };
    if !entitled {
        return Err(MeetingFailure {
            uncertain: false,
            message: "Your DefComm Meeting subscription is not currently active. Activate or renew your subscription before creating a meeting.",
        });
    }
    Ok(())
}

/// Creates a personal/user-owned room with the organizer's actual DefComm
/// account token. The Meeting Server verifies the opaque Sanctum bearer at
/// `/user/profile`, derives ownership from `user_enid`, applies its own billing
/// entitlement checks, and automatically makes the creator the room host.
pub async fn create_room(
    state: &AppState,
    identity: &Identity,
    event_id: Uuid,
    title: &str,
    description: Option<&str>,
) -> Result<MeetingRoom, MeetingFailure> {
    if identity.kind != AuthKind::Defcomm {
        return Err(MeetingFailure {
            uncertain: false,
            message: "Creating a DefComm Meeting requires an authenticated DefComm account.",
        });
    }
    let token = identity
        .upstream_access_token
        .as_deref()
        .ok_or(MeetingFailure {
            uncertain: false,
            message: "The verified DefComm account session is unavailable. Please sign in again.",
        })?;
    let marker = format!("[defcomm-calendar-event:{event_id}]");
    let full_description = match description.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => format!("{value}\n\n{marker}"),
        None => marker.clone(),
    };
    let url = format!("{}/rooms", state.config.meet_base_url.trim_end_matches('/'));
    let response = state.http.post(url).bearer_auth(token)
        .header("Accept", "application/json")
        .json(&json!({ "name": meeting_room_name(title), "description": full_description, "is_private": true }))
        .send().await;

    let response = match response {
        Ok(response) if response.status().is_success() => response,
        Ok(response) if !response.status().is_server_error() => {
            return Err(MeetingFailure {
                uncertain: false,
                message: "The Meeting Server rejected room creation. Check your DefComm session and meeting entitlement.",
            });
        }
        Ok(_) | Err(_) => {
            // The POST may have committed remotely before the response was lost.
            // Query the authenticated user's rooms for the unique event marker.
            match find_created_room(state, token, &marker).await {
                Ok(Some(room)) => return Ok(room),
                _ => {
                    return Err(MeetingFailure {
                        uncertain: true,
                        message: "The Meeting Server's room-creation result is uncertain. Calendar checked the organizer's room list but could not safely identify one room. Do not create another meeting until this event is reconciled.",
                    });
                }
            }
        }
    };

    let body: Value = match response.json().await {
        Ok(body) => body,
        Err(_) => match find_created_room(state, token, &marker).await {
            Ok(Some(room)) => return Ok(room),
            _ => {
                return Err(MeetingFailure {
                    uncertain: true,
                    message: "The Meeting Server response could not be read. Calendar checked the organizer's room list but could not safely identify one room.",
                });
            }
        },
    };
    parse_room(&body, &state.config.meet_join_base_url)
        .ok_or(MeetingFailure { uncertain: true, message: "The Meeting Server did not return a valid room code. The room may have been created; reconciliation is required." })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_meeting_server_room_code_shape() {
        assert!(valid_room_code("abcd-efgh-ijkl"));
        assert!(valid_room_code("a1b2-c3d4-e5f6"));
        assert!(!valid_room_code("abcdefghijkl"));
        assert!(!valid_room_code("abcd-efgh-ijk"));
        assert!(!valid_room_code("abcd_efgh_ijkl"));
        assert!(!valid_room_code("abcd-efgh-ijkl.evil.example"));
    }

    #[test]
    fn meeting_room_name_obeys_meeting_server_length_and_control_rules() {
        let name = meeting_room_name(&format!("  Planning\n session {}  ", "x".repeat(160)));
        assert_eq!(name.chars().count(), 120);
        assert!(!name.chars().any(char::is_control));
        assert!(meeting_room_name("Planning\n session").starts_with("Planning session"));
    }

    #[test]
    fn room_response_uses_trusted_join_origin() {
        let value =
            json!({"id":"00000000-0000-0000-0000-000000000001","room_code":"abcd-efgh-ijkl"});
        let room = parse_room(&value, "https://meet.defcomm.ng/").unwrap();
        assert_eq!(
            room.join_url,
            "https://meet.defcomm.ng/join?roomCode=abcd-efgh-ijkl"
        );
    }
}
