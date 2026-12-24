use super::*;
use std::cell::{Cell, RefCell};
use tokio::time::Instant;

fn can_retry(outcome: &Result<StatusCode, usize>) -> Option<Failure> {
    let failed = match outcome {
        Ok(status) => retryable_status(*status),
        Err(_) => true,
    };
    failed.then(|| Failure {
        what: "the service failed".into(),
        unreachable: false,
        handed_over: false,
    })
}

fn cannot_connect<T>(outcome: &Result<T, usize>) -> Option<Failure> {
    outcome.is_err().then(|| Failure {
        what: "no connection".into(),
        unreachable: true,
        handed_over: false,
    })
}

/// Nobody listens.
fn deaf(_: Option<String>) {}

#[tokio::test(start_paused = true)]
async fn ten_retries_double_the_wait_then_cap_at_thirty_seconds() {
    let token = CancellationToken::new();
    let starts = RefCell::new(Vec::new());
    let result = retry(
        &token,
        || async {
            let mut starts = starts.borrow_mut();
            starts.push(Instant::now());
            Err::<StatusCode, _>(starts.len())
        },
        can_retry,
        deaf,
    )
    .await;
    assert_eq!(result, Some(Err(11)), "the initial request is not a retry");
    let starts = starts.into_inner();
    let waits: Vec<_> = starts
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).as_millis())
        .collect();
    assert_eq!(
        waits,
        [200, 400, 800, 1600, 3200, 6400, 12800, 25600, 30000, 30000]
    );
    assert_eq!(
        Instant::now() - starts[0],
        Duration::from_secs(111),
        "no wait after the final attempt"
    );
}

#[tokio::test(start_paused = true)]
async fn only_rate_limits_and_server_statuses_retry_and_final_errors_keep_their_meaning() {
    for code in [
        200, 204, 302, 400, 401, 403, 404, 408, 422, 429, 500, 503, 529, 599,
    ] {
        let status = StatusCode::from_u16(code).unwrap();
        let calls = Cell::new(0);
        let result = retry(
            &CancellationToken::new(),
            || async {
                calls.set(calls.get() + 1);
                Ok(status)
            },
            can_retry,
            deaf,
        )
        .await;
        assert_eq!(result, Some(Ok(status)));
        let retryable = code == 429 || code >= 500;
        assert_eq!(calls.get(), if retryable { 11 } else { 1 }, "HTTP {code}");
        if code >= 400 {
            let payload = chat_http_failure(code, "fixture failure");
            assert_eq!(payload["error"]["retryable"], retryable);
            assert_eq!(payload["error"]["transient"], retryable);
            assert_eq!(
                payload["error"]["blame"],
                if retryable { "provider" } else { "request" }
            );
            assert_eq!(
                payload["error"]["code"],
                match code {
                    429 => "provider.rate_limit",
                    500..=599 => "provider.unavailable",
                    _ => "provider.bad_request",
                }
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_success_on_the_last_retry_is_returned_without_an_extra_wait() {
    let calls = Cell::new(0);
    let started = Instant::now();
    let result = retry(
        &CancellationToken::new(),
        || async {
            calls.set(calls.get() + 1);
            if calls.get() < 11 {
                Err(calls.get())
            } else {
                Ok(StatusCode::OK)
            }
        },
        can_retry,
        deaf,
    )
    .await;
    assert_eq!(result, Some(Ok(StatusCode::OK)));
    assert_eq!(calls.get(), 11);
    assert_eq!(Instant::now() - started, Duration::from_secs(111));
}

#[tokio::test(start_paused = true)]
async fn cancellation_before_sending_does_not_start_an_attempt() {
    let token = CancellationToken::new();
    token.cancel();
    let result = retry(
        &token,
        || async { panic!("cancelled request was sent") },
        can_retry,
        deaf,
    )
    .await;
    assert!(result.is_none());
}

#[tokio::test(start_paused = true)]
async fn cancellation_interrupts_an_active_send() {
    let token = CancellationToken::new();
    let calls = Cell::new(0);
    let work = retry(
        &token,
        || async {
            calls.set(calls.get() + 1);
            std::future::pending::<Result<StatusCode, usize>>().await
        },
        can_retry,
        deaf,
    );
    tokio::pin!(work);
    assert!(futures_util::poll!(&mut work).is_pending());
    assert_eq!(calls.get(), 1);
    token.cancel();
    assert!(work.await.is_none());
    assert_eq!(calls.get(), 1);
}

#[tokio::test(start_paused = true)]
async fn cancellation_during_backoff_wins_even_when_the_timer_is_already_ready() {
    for timer_ready in [false, true] {
        let token = CancellationToken::new();
        let calls = Cell::new(0);
        let work = retry(
            &token,
            || async {
                calls.set(calls.get() + 1);
                Err(calls.get())
            },
            can_retry,
            deaf,
        );
        tokio::pin!(work);
        assert!(futures_util::poll!(&mut work).is_pending());
        assert_eq!(calls.get(), 1);
        if timer_ready {
            tokio::time::advance(Duration::from_millis(200)).await;
        }
        token.cancel();
        assert!(work.await.is_none());
        tokio::time::advance(Duration::from_secs(30)).await;
        assert_eq!(
            calls.get(),
            1,
            "cancellation must not launch another request"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_non_replayable_body_and_invalid_request_fail_without_waiting() {
    let client = Client::new();
    let body = reqwest::Body::wrap_stream(futures_util::stream::pending::<
        Result<Vec<u8>, std::io::Error>,
    >());
    let request = client
        .post("http://127.0.0.1:1")
        .body(body)
        .build()
        .unwrap();
    let started = Instant::now();
    let error = send(&client, request, &CancellationToken::new(), &|_| {})
        .await
        .unwrap_err();
    assert!(matches!(error, SendError::NotReplayable));
    assert!(!error.retryable());
    let error = SendError::Transport(client.post("http://[invalid").build().unwrap_err());
    assert!(!error.retryable());
    let result = send_chat(
        &client,
        client.post("http://[invalid"),
        false,
        "http://[invalid",
        &CancellationToken::new(),
        &|_| {},
    )
    .await
    .unwrap_err();
    assert_eq!(result["error"]["retryable"], false);
    assert_eq!(Instant::now(), started);
}

/// How long each try takes, and what follows from it: the starts of the tries,
/// the whole time, and what the person gets to read.
async fn without_a_connection(each: Duration) -> (Vec<Duration>, Duration, Vec<String>) {
    let began = Instant::now();
    let starts = RefCell::new(Vec::new());
    let told = RefCell::new(Vec::new());
    let result = retry(
        &CancellationToken::new(),
        || async {
            starts.borrow_mut().push(began.elapsed());
            tokio::time::sleep(each).await;
            Err::<(), _>(starts.borrow().len())
        },
        cannot_connect,
        |line| told.borrow_mut().push(line.unwrap()),
    )
    .await;
    let starts = starts.into_inner();
    assert_eq!(result, Some(Err(starts.len())));
    (starts, began.elapsed(), told.into_inner())
}

#[tokio::test(start_paused = true)]
async fn without_a_connection_it_ends_within_a_minute() {
    // It is refused at once, or nothing comes back.
    for (each, tries) in [(Duration::ZERO, 10), (CONNECT_TIMEOUT, 5)] {
        let (starts, whole, told) = without_a_connection(each).await;
        assert_eq!(starts.len(), tries);
        assert!(whole <= UNREACHABLE, "{whole:?}");
        assert!(
            starts.last().unwrap() > &(UNREACHABLE / 2),
            "a network that comes back gets its chance: {starts:?}"
        );
        assert_eq!(told.len(), tries);
        let end = "Trying again in 200ms (retry 1, for a minute at most)";
        assert_eq!(told[0], format!("no connection. {end}"));
        let last = format!("no connection. Gave up after {tries} tries");
        assert_eq!(told.last(), Some(&last));
    }
}

/// Once there is a connection, the service is busy and not out of reach.
#[tokio::test(start_paused = true)]
async fn the_minute_begins_anew_after_a_connection() {
    let tries = Cell::new(0);
    let began = Instant::now();
    let told = RefCell::new(Vec::new());
    let result = retry(
        &CancellationToken::new(),
        || async {
            tries.set(tries.get() + 1);
            match tries.get() {
                4 => Ok(StatusCode::SERVICE_UNAVAILABLE),
                7 => Ok(StatusCode::OK),
                _ => {
                    tokio::time::sleep(CONNECT_TIMEOUT).await;
                    Err(tries.get())
                }
            }
        },
        |outcome| match outcome {
            Ok(_) => can_retry(outcome),
            Err(_) => cannot_connect(outcome),
        },
        |line| told.borrow_mut().push(line),
    )
    .await;
    assert_eq!(result, Some(Ok(StatusCode::OK)));
    assert!(began.elapsed() > UNREACHABLE);
    let told = told.into_inner();
    assert_eq!(told.len(), 7);
    let busy = "the service failed. Trying again in 1.6s (retry 4 of 10)";
    assert_eq!(told[3].as_deref(), Some(busy));
    assert_eq!(told[6], None, "it answers now");
}

#[tokio::test(start_paused = true)]
async fn the_last_failure_says_that_it_was_the_last() {
    let told = RefCell::new(Vec::new());
    let outcome = retry(
        &CancellationToken::new(),
        || async { Ok::<_, usize>(StatusCode::TOO_MANY_REQUESTS) },
        can_retry,
        |line| told.borrow_mut().push(line.unwrap()),
    )
    .await;
    assert_eq!(outcome, Some(Ok(StatusCode::TOO_MANY_REQUESTS)));
    let told = told.into_inner();
    assert_eq!(told.len(), 11);
    assert!(told[9].ends_with("Trying again in 30s (retry 10 of 10)"));
    assert_eq!(told[10], "the service failed. Gave up after 11 tries");
}

/// Eight times too many requests and two errors leave one try. It must not go to
/// the other form, or its failure would be taken for an answer to this one.
#[tokio::test(start_paused = true)]
async fn the_last_try_never_has_the_other_form() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let served = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let statuses = [429, 429, 429, 429, 429, 429, 429, 429, 502, 502, 503];
        statuses.map(|status| {
            let (mut socket, _) = listener.accept().unwrap();
            let mut head = [0; 1024];
            let read = socket.read(&mut head).unwrap();
            let answer = "X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
            write!(socket, "HTTP/1.1 {status} {answer}").unwrap();
            head[..read].starts_with(b"PUT ")
        })
    });
    let client = Client::builder().no_proxy().build().unwrap();
    let request = client.post(&url).build().unwrap();
    let other = client.put(&url).build().unwrap();
    let token = CancellationToken::new();
    let sent = send_either(&client, request, Some(other), false, &token, &|_| {}).await;
    let (response, to_other) = sent.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(!to_other);
    assert_eq!(served.join().unwrap(), [false; 11]);
}

/// A request to `url` with this client, given up after the first failure.
async fn first_failure(client: Client, url: &str) -> Failure {
    let request = client.post(url).body("x").build().unwrap();
    let service = service(&request);
    let outcome = client.execute(request).await.map_err(SendError::Transport);
    Failure::of(&outcome, &service, false).expect("it can be tried again")
}

struct Nowhere;

impl reqwest::dns::Resolve for Nowhere {
    fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async { Err("no such name".into()) })
    }
}

#[tokio::test]
async fn failures_before_and_after_a_connection_are_told_apart() {
    let direct = || {
        let short = Duration::from_millis(200);
        Client::builder().no_proxy().connect_timeout(short)
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();

    // It takes the connection, but never a word about TLS. The one client here
    // that waits as long as the real one.
    let url = format!("https://{address}/v1");
    let began = std::time::Instant::now();
    let failure = first_failure(builder().no_proxy().build().unwrap(), &url).await;
    let waited = began.elapsed().as_secs();
    assert!((9..15).contains(&waited), "{waited} s");
    let expected = format!("cannot reach {address}: the connection timed out");
    assert_eq!((failure.what, failure.unreachable), (expected, true));

    let nowhere = direct().dns_resolver(Nowhere).build().unwrap();
    let failure = first_failure(nowhere, "http://models.invalid/v1?key=secret").await;
    let expected = "cannot reach models.invalid: no such name".to_string();
    assert_eq!((failure.what, failure.unreachable), (expected, true));

    let closing = std::thread::spawn(move || {
        // The first is the one above, which has gone.
        for _ in 0..2 {
            drop(listener.accept().unwrap());
        }
    });
    let url = format!("http://{address}/v1");
    let failure = first_failure(direct().build().unwrap(), &url).await;
    closing.join().unwrap();
    let start = format!("{address} did not answer: ");
    assert!(failure.what.starts_with(&start), "{}", failure.what);
    assert!(!failure.unreachable);

    let failure = first_failure(direct().build().unwrap(), &url).await;
    let expected = format!("cannot reach {address}: Connection refused");
    assert_eq!((failure.what, failure.unreachable), (expected, true));
}
