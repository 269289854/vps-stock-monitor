//! Authenticated Server-Sent Events stream (`GET /api/v1/events/stream`).

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use chrono::Utc;
use futures::stream::{self, Stream, StreamExt};
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::BroadcastStream;
use vsm_core::domain::MonitorEventKind;

use crate::auth::AuthenticatedAdmin;
use crate::state::AppState;

const SSE_HEARTBEAT_INTERVAL_SECS: u64 = 15;

/// `GET /api/v1/events/stream` — authenticated real-time SSE stream for admin dashboard.
pub async fn stream_events(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.event_bus.subscribe();
    let interval = Duration::from_secs(SSE_HEARTBEAT_INTERVAL_SECS);

    let events_stream = BroadcastStream::new(rx).filter_map(|item| async move {
        match item {
            Ok(event) => {
                let data = serde_json::to_string(&event).unwrap_or_else(|_| "{}".to_owned());
                Some(Ok::<Event, Infallible>(
                    Event::default().event(event.kind.as_str()).data(data),
                ))
            }
            Err(BroadcastStreamRecvError::Lagged(skipped)) => {
                tracing::warn!(skipped, "SSE subscriber lagged behind MonitorEventBus");
                None
            }
        }
    });

    let start = tokio::time::Instant::now() + interval;
    let heartbeat_stream = stream::unfold(
        tokio::time::interval_at(start, interval),
        |mut ticker| async move {
            ticker.tick().await;
            let payload = serde_json::json!({
                "kind": MonitorEventKind::Heartbeat,
                "occurredAt": Utc::now(),
            })
            .to_string();
            let ev = Ok::<Event, Infallible>(
                Event::default()
                    .event(MonitorEventKind::Heartbeat.as_str())
                    .data(payload),
            );
            Some((ev, ticker))
        },
    );

    let combined = stream::select(events_stream, heartbeat_stream);
    Sse::new(combined).keep_alive(KeepAlive::new().interval(interval))
}
