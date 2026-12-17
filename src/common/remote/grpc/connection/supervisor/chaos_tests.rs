//! Virtual-time chaos tests: deterministically compress real-world server
//! outages (restart, crash, prolonged downtime) into paused tokio time so the
//! full 1/5/10/30/60 minute matrix runs in milliseconds.

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use super::super::{
    AvailabilityPolicy, Connection, ConnectionHandle, ConnectionListener, Connector, HandlerMap,
    Transport,
    config::ConnectionSettings,
    error_messages,
    test_support::{server_check_payload, test_spawner},
};
use super::tests::ScriptedTransport;
use super::*;
use crate::api::error::Error;
use crate::common::remote::grpc::message::GrpcMessageBuilder;
use crate::common::remote::grpc::message::response::HealthCheckResponse;
use crate::common::remote::grpc::nacos_grpc_service::GrpcStream;
use crate::nacos_proto::v2::Payload;

const STEP: Duration = Duration::from_millis(100);
/// Upper bound on handshake latency for the in-memory mock (the supervisor
/// only waits on timers if negotiation itself stalls).
const MOCK_HANDSHAKE_SLACK: Duration = Duration::from_secs(1);

enum ServerMode {
    Up = 0,
    Refused = 1,
    HangingHandshake = 2,
}

impl ServerMode {
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Up,
            1 => Self::Refused,
            _ => Self::HangingHandshake,
        }
    }
}

struct FaultServer {
    mode: AtomicU8,
    connection_seq: AtomicUsize,
    attempts: Mutex<Vec<tokio::time::Instant>>,
    transports: Mutex<Vec<Arc<ScriptedTransport>>>,
}

impl FaultServer {
    fn new_up() -> Arc<Self> {
        Arc::new(Self {
            mode: AtomicU8::new(ServerMode::Up as u8),
            connection_seq: AtomicUsize::new(0),
            attempts: Mutex::new(Vec::new()),
            transports: Mutex::new(Vec::new()),
        })
    }

    fn set_mode(&self, mode: ServerMode) {
        self.mode.store(mode as u8, Ordering::SeqCst);
    }

    fn attempt_times(&self) -> Vec<tokio::time::Instant> {
        self.attempts.lock().expect("attempts lock").clone()
    }

    fn current_transport(&self) -> Arc<ScriptedTransport> {
        self.transports
            .lock()
            .expect("transports lock")
            .last()
            .cloned()
            .expect("a transport has been created")
    }

    fn drop_connection(&self) {
        self.current_transport().close_stream();
    }
}

struct FaultConnector {
    server: Arc<FaultServer>,
}

#[async_trait]
impl Connector for FaultConnector {
    async fn connect(&mut self) -> Result<Arc<dyn Transport>, Error> {
        self.server
            .attempts
            .lock()
            .expect("attempts lock")
            .push(tokio::time::Instant::now());
        match ServerMode::from_u8(self.server.mode.load(Ordering::SeqCst)) {
            ServerMode::Up => {
                let seq = self.server.connection_seq.fetch_add(1, Ordering::SeqCst) + 1;
                let transport = Arc::new(ScriptedTransport::new(server_check_payload(
                    &format!("c-{seq}"),
                    true,
                )));
                self.server
                    .transports
                    .lock()
                    .expect("transports lock")
                    .push(transport.clone());
                Ok(transport)
            }
            ServerMode::Refused => Err(Error::ErrResult("connection refused".to_string())),
            ServerMode::HangingHandshake => Ok(Arc::new(HangingCheckTransport)),
        }
    }
}

/// Accepts the TCP-like connection but never answers the server check, like a
/// server that is reachable but frozen during startup.
struct HangingCheckTransport;

#[async_trait]
impl Transport for HangingCheckTransport {
    async fn unary(&self, _payload: Payload) -> Result<Payload, Error> {
        std::future::pending::<Result<Payload, Error>>().await
    }

    async fn open_stream(
        &self,
        _request: GrpcStream<Payload>,
    ) -> Result<GrpcStream<Result<Payload, Error>>, Error> {
        Err(Error::ErrResult(
            "open_stream is not reached while server check hangs".to_string(),
        ))
    }
}

fn start_with_recorder(
    server: &Arc<FaultServer>,
    settings: ConnectionSettings,
) -> (ConnectionHandle, StartupWaiter, Arc<Mutex<Vec<String>>>) {
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let connected: ConnectionListener = {
        let events = events.clone();
        Arc::new(move |id: String| events.lock().expect("events lock").push(format!("up:{id}")))
    };
    let disconnected: ConnectionListener = {
        let events = events.clone();
        Arc::new(move |id: String| {
            events
                .lock()
                .expect("events lock")
                .push(format!("down:{id}"))
        })
    };
    let (handle, waiter) = ConnectionHandle::start_with(
        "chaos".to_string(),
        FaultConnector {
            server: server.clone(),
        },
        HandlerMap::new(),
        settings,
        StartupMode::WaitForReady { max_attempts: 1 },
        Some(connected),
        Some(disconnected),
        test_spawner(),
    );
    (handle, waiter, events)
}

/// Advances paused time in small steps, yielding between them, so periodic
/// timers (backoff, health, request deadlines) fire in order at their due
/// times instead of collapsing into a single jump. Returns whether `done`
/// became true before `limit` elapsed.
async fn drive(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        tokio::task::yield_now().await;
        if done() {
            return true;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return done();
        }
        let step = STEP.min(deadline - now);
        tokio::time::advance(step).await;
    }
}

async fn wait_events(events: &Arc<Mutex<Vec<String>>>, expected: &[&str]) {
    let matched = drive(Duration::from_secs(1), || {
        events.lock().expect("events lock").len() == expected.len()
    })
    .await;
    assert!(
        matched,
        "listener events did not reach {expected:?}, got {:?}",
        events.lock().expect("events lock")
    );
    assert_eq!(events.lock().expect("events lock").as_slice(), expected);
}

fn business_payload() -> Payload {
    GrpcMessageBuilder::new(HealthCheckResponse::default())
        .build()
        .into_payload()
        .expect("business payload")
}

/// Full-downtime matrix: a running client loses its connection, the server
/// refuses connections for 1, 5, 10, 30 and 60 minutes, then comes back.
async fn run_outage_case(outage: Duration) {
    let request_timeout = ConnectionSettings::default().request_timeout;
    let max_backoff = Duration::from_secs(30);

    let server = FaultServer::new_up();
    let (handle, waiter, events) = start_with_recorder(&server, ConnectionSettings::default());
    waiter.wait().await.expect("initial connection");
    wait_events(&events, &["up:c-1"]).await;

    // Fault injection: server stops accepting connections and the active
    // stream drops (what a restart or crash looks like from the client).
    server.set_mode(ServerMode::Refused);
    server.drop_connection();
    let down_at = tokio::time::Instant::now();
    assert!(
        drive(Duration::from_secs(1), || {
            matches!(handle.state(), ConnectionState::Backoff { attempt: 1 })
        })
        .await,
        "outage {outage:?}: disconnect must enter backoff, state {:?}",
        handle.state()
    );
    wait_events(&events, &["up:c-1", "down:c-1"]).await;

    // Fail-fast requests do not wait while the connection is unavailable.
    let fail_fast = handle
        .send_request(Payload::default(), AvailabilityPolicy::FailFast)
        .await;
    assert!(
        matches!(fail_fast, Err(Error::ConnectionUnavailable)),
        "outage {outage:?}: fail-fast during outage returned {fail_fast:?}"
    );

    // Wait-for-ready requests share the request budget instead of hanging.
    let requester = {
        let handle = handle.clone();
        tokio::spawn(async move {
            handle
                .send_request(Payload::default(), AvailabilityPolicy::WaitForReady)
                .await
        })
    };
    let probe_started = tokio::time::Instant::now();
    let probe_result = requester.await.expect("request task");
    let probe_elapsed = probe_started.elapsed();
    assert!(
        matches!(
            &probe_result,
            Err(Error::ClientUnhealthy(message)) if message == error_messages::NOT_READY
        ),
        "outage {outage:?}: wait-for-ready during outage returned {probe_result:?}"
    );
    assert!(
        probe_elapsed <= request_timeout + Duration::from_millis(200),
        "outage {outage:?}: request waited {probe_elapsed:?}, exceeding the {request_timeout:?} budget"
    );

    // Stay down for the rest of the configured outage window.
    let outage_end = down_at + outage;
    let outage_remaining = outage_end.saturating_duration_since(tokio::time::Instant::now());
    drive(outage_remaining, || {
        tokio::time::Instant::now() >= outage_end
    })
    .await;
    assert!(
        !matches!(handle.state(), ConnectionState::Ready { .. }),
        "outage {outage:?}: connection must not be ready while the server refuses connections"
    );
    assert_eq!(
        events.lock().expect("events lock").as_slice(),
        &["up:c-1", "down:c-1"],
        "outage {outage:?}: no listener events while down"
    );

    // Retry cadence: every gap is within the equal-jitter window
    // [full/2, full] with full capped at 30s, and the attempt count over the
    // outage stays bounded (no reconnect storm, no silent stall).
    let attempts: Vec<_> = server
        .attempt_times()
        .into_iter()
        .filter(|attempt| *attempt > down_at)
        .collect();
    assert!(
        attempts.len() >= 2,
        "outage {outage:?}: expected retries during the outage, saw {}",
        attempts.len()
    );
    // Fastest legal retry cadence is the 15s half of the capped 30s window;
    // + 12 covers the 6-attempt ramp before the cap plus timer-step slack.
    let max_attempts = outage.as_secs() / 15 + 12;
    assert!(
        attempts.len() as u64 <= max_attempts,
        "outage {outage:?}: {} attempts exceed the bounded retry rate ({max_attempts})",
        attempts.len()
    );
    let mut previous = down_at;
    for (index, attempt) in attempts.iter().enumerate() {
        let full = Duration::from_millis(500)
            .saturating_mul(2u32.saturating_pow(index.min(32) as u32))
            .min(max_backoff);
        let gap = attempt.saturating_duration_since(previous);
        assert!(
            gap + STEP * 2 >= full / 2 && gap <= full + STEP * 2,
            "outage {outage:?}: retry gap {gap:?} at index {index} outside [{:?}, {:?}]",
            full / 2,
            full
        );
        previous = *attempt;
    }
    // Once the cap is reached, gaps stay within the capped window.
    if let Some(last_gap) = attempts
        .windows(2)
        .last()
        .map(|pair| pair[1].saturating_duration_since(pair[0]))
        .filter(|_| attempts.len() >= 8)
    {
        assert!(
            last_gap + STEP * 2 >= max_backoff / 2 && last_gap <= max_backoff + STEP * 2,
            "outage {outage:?}: steady-state gap {last_gap:?} outside capped backoff window"
        );
    }

    // Server recovers: reconnect latency is bounded by the backoff cap.
    server.set_mode(ServerMode::Up);
    let recovered_at = tokio::time::Instant::now();
    let reconnected = drive(max_backoff + MOCK_HANDSHAKE_SLACK, || {
        matches!(
            handle.state(),
            ConnectionState::Ready { connection_id } if connection_id == "c-2"
        )
    })
    .await;
    assert!(
        reconnected,
        "outage {outage:?}: did not reconnect within the backoff cap, state {:?}",
        handle.state()
    );
    let recovery_latency = recovered_at.elapsed();
    assert!(
        recovery_latency <= max_backoff + STEP * 2,
        "outage {outage:?}: reconnect took {recovery_latency:?} after server recovery"
    );
    wait_events(&events, &["up:c-1", "down:c-1", "up:c-2"]).await;

    // The recovered connection serves requests again.
    let transport = server.current_transport();
    let payload = business_payload();
    transport.push_unary(Ok(payload.clone()));
    let response = handle
        .send_request(Payload::default(), AvailabilityPolicy::FailFast)
        .await
        .expect("request after recovery");
    assert_eq!(
        response, payload,
        "outage {outage:?}: request after recovery"
    );

    drop(handle);
}

#[tokio::test(start_paused = true)]
async fn test_outage_matrix_1_5_10_30_60_minutes() {
    for minutes in [1u64, 5, 10, 30, 60] {
        run_outage_case(Duration::from_secs(minutes * 60)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn test_flapping_connections_do_not_reset_backoff() {
    let server = FaultServer::new_up();
    let (handle, waiter, events) = start_with_recorder(&server, ConnectionSettings::default());
    waiter.wait().await.expect("initial connection");

    let flap_rounds = 5u32;
    for round in 1..=flap_rounds {
        // The previous connection just became ready; drop it before the
        // stable-reset window (10s) elapses.
        server.drop_connection();
        assert!(
            drive(Duration::from_secs(1), || {
                matches!(handle.state(), ConnectionState::Backoff { attempt } if attempt == round)
            })
            .await,
            "round {round}: expected Backoff attempt {round}, state {:?}",
            handle.state()
        );
        assert!(
            drive(Duration::from_secs(31), || {
                matches!(handle.state(), ConnectionState::Ready { .. })
            })
            .await,
            "round {round}: expected reconnect after backoff, state {:?}",
            handle.state()
        );
    }
    // Initial up plus one down/up pair per flap round.
    let expected = 1 + flap_rounds as usize * 2;
    let mut expected_events = vec!["up:c-1".to_string()];
    for round in 1..=flap_rounds as usize {
        expected_events.push(format!("down:c-{round}"));
        expected_events.push(format!("up:c-{}", round + 1));
    }
    assert_eq!(expected_events.len(), expected);
    let expected_refs: Vec<&str> = expected_events.iter().map(String::as_str).collect();
    wait_events(&events, &expected_refs).await;

    // A connection that survives past stable_reset_after resets the counter.
    tokio::time::advance(Duration::from_secs(10)).await;
    server.drop_connection();
    assert!(
        drive(Duration::from_secs(1), || {
            matches!(handle.state(), ConnectionState::Backoff { attempt: 1 })
        })
        .await,
        "stable connection must reset backoff to attempt 1, state {:?}",
        handle.state()
    );
    drop(handle);
}

#[tokio::test(start_paused = true)]
async fn test_hanging_handshake_during_outage_does_not_stall_retries() {
    let server = FaultServer::new_up();
    let (handle, waiter, _events) = start_with_recorder(&server, ConnectionSettings::default());
    waiter.wait().await.expect("initial connection");

    // Server is reachable on TCP but freezes during the handshake. Each
    // attempt must time out (server_check_timeout = 3s), back off and retry.
    server.set_mode(ServerMode::HangingHandshake);
    server.drop_connection();
    assert!(
        drive(Duration::from_secs(1), || {
            matches!(handle.state(), ConnectionState::Backoff { .. })
        })
        .await,
        "hanging handshake must fail into backoff, state {:?}",
        handle.state()
    );
    let outage_end = tokio::time::Instant::now() + Duration::from_secs(5 * 60);
    drive(
        outage_end.saturating_duration_since(tokio::time::Instant::now()),
        || tokio::time::Instant::now() >= outage_end,
    )
    .await;
    assert!(
        !matches!(handle.state(), ConnectionState::Ready { .. }),
        "hanging handshake must never become ready"
    );
    let attempts = server
        .attempt_times()
        .into_iter()
        .skip(1)
        .collect::<Vec<_>>();
    assert!(
        attempts.len() >= 5,
        "hanging handshake must keep retrying, saw {} attempts",
        attempts.len()
    );
    assert!(
        attempts.len() <= 30,
        "hanging handshake retries must stay bounded, saw {} attempts",
        attempts.len()
    );
    for pair in attempts.windows(2) {
        let gap = pair[1].saturating_duration_since(pair[0]);
        assert!(
            gap >= Duration::from_secs(3),
            "attempt gap {gap:?} shorter than the server-check timeout"
        );
    }

    server.set_mode(ServerMode::Up);
    assert!(
        drive(Duration::from_secs(35), || {
            matches!(handle.state(), ConnectionState::Ready { .. })
        })
        .await,
        "server recovery after hanging handshakes must reconnect within the cap, state {:?}",
        handle.state()
    );
    drop(handle);
}
