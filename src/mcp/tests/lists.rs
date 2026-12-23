//! A server's list of tools, which can be long, endless, or no list.

use std::time::Instant;

use super::*;

/// `page(cursor)` gives one page of the list.
const LISTS: &str = "
def pages(page, reply=lambda r: answer(r, text('still here'))):
    for line in sys.stdin:
        log.write(line)
        message = json.loads(line)
        method = message.get('method')
        if method == 'initialize': answer(message, {'protocolVersion': '2025-06-18', 'capabilities': {},
            'serverInfo': {'name': 'lists', 'version': '1'}})
        elif method == 'tools/list': page(message, int(message['params'].get('cursor', 0)))
        elif method == 'tools/call': reply(message)
def tools(names): return [{'name': 't%d' % n} for n in names]
";

fn listed(
    fixture: &Fixture,
    page: &str,
    limits: Limits,
) -> (Connection, Result<usize, CallFailure>) {
    let script = format!("{LISTS}{page}\npages(page)");
    let mut connection = fixture.open(&script, limits).unwrap();
    let tools = connection.list_tools(&CancellationToken::new());
    (connection, tools.map(|tools| tools.len()))
}

#[track_caller]
fn still_usable(connection: &mut Connection, failure: &CallFailure) {
    assert!(!failure.connection_ended, "{failure:?}");
    let result = call(connection, json!({})).unwrap();
    assert_eq!(result["content"][0]["text"], "still here");
}

#[test]
fn every_page_is_read_in_order_and_as_it_is() {
    let fixture = Fixture::new();
    let script = format!(
        "{LISTS}
all = [{{'name': 'a', 'x-own': [1, {{'b': None}}]}}, {{'name': 'b', 'annotations': {{'madeUp': 1}}}}, {{'name': 'c'}}]
def page(r, n): answer(r, {{'tools': all[n:n + 1], **({{'nextCursor': str(n + 1)}} if n < 2 else {{'nextCursor': ''}})}})
pages(page)"
    );
    let mut connection = fixture.open(&script, limits()).unwrap();
    let tools = connection.list_tools(&CancellationToken::new()).unwrap();
    let expected = [
        json!({"name": "a", "x-own": [1, {"b": null}]}),
        json!({"name": "b", "annotations": {"madeUp": 1}}),
        json!({"name": "c"}),
    ];
    assert_eq!(tools, expected.map(ListedTool));
    let received = fixture.received();
    assert!(received[2]["params"].get("cursor").is_none());
    assert_eq!(received[3]["params"]["cursor"], "1");
    assert_eq!(received[4]["params"]["cursor"], "2");
    assert_eq!(received.len(), 5);
}

#[test]
fn a_list_has_as_many_pages_and_tools_as_the_limit_and_no_more() {
    let last = |last: usize| {
        format!(
            "def page(r, n): answer(r, {{'tools': tools([n]), **({{'nextCursor': str(n + 1)}} \
             if n + 1 < {last} else {{}})}})"
        )
    };
    let whole =
        |tools: usize| format!("def page(r, n): answer(r, {{'tools': tools(range({tools}))}})");
    let roomy = Limits {
        answer_values: 100_000,
        ..limits()
    };
    for (page, found) in [
        (last(MOST_PAGES - 1), MOST_PAGES - 1),
        (last(MOST_PAGES), MOST_PAGES),
        (whole(MOST_TOOLS - 1), MOST_TOOLS - 1),
        (whole(MOST_TOOLS), MOST_TOOLS),
        (whole(0), 0),
    ] {
        let (_, tools) = listed(&Fixture::new(), &page, roomy);
        assert_eq!(tools.unwrap(), found);
    }
    let endless = "def page(r, n): answer(r, {'tools': [], 'nextCursor': '0'})".to_owned();
    for (page, says) in [
        (last(MOST_PAGES + 1), "more than 100 pages"),
        (endless, "more than 100 pages"),
        (whole(MOST_TOOLS + 1), "more than 1000 tools"),
    ] {
        let fixture = Fixture::new();
        let (mut connection, tools) = listed(&fixture, &page, roomy);
        let failure = tools.unwrap_err();
        assert!(failure.message.contains(says), "{failure:?}");
        still_usable(&mut connection, &failure);
        assert!(fixture.received().len() <= 3 + MOST_PAGES);
    }
}

/// Page by page it could come to a hundred times what one answer may have.
#[test]
fn all_pages_together_are_no_longer_than_one_answer() {
    // {"name":"…"} with a name as long as it takes
    let page = |bytes: usize| {
        format!(
            "def page(r, n): answer(r, {{'tools': [{{'name': 'x' * ({bytes} // 2 - 11 + n)}}], \
             **({{'nextCursor': '1'}} if n == 0 else {{}})}})"
        )
    };
    let limits = Limits {
        answer_bytes: 20_001,
        ..limits()
    };
    for bytes in [19_998, 20_000] {
        let (_, tools) = listed(&Fixture::new(), &page(bytes), limits);
        assert_eq!(tools.unwrap(), 2, "{bytes}");
    }
    let (mut connection, tools) = listed(&Fixture::new(), &page(20_002), limits);
    let failure = tools.unwrap_err();
    assert!(failure.message.contains("20001 bytes"), "{failure:?}");
    still_usable(&mut connection, &failure);
}

/// Each value takes far more memory than its length.
#[test]
fn all_pages_together_have_no_more_values_than_one_answer() {
    // Itself, its name, the list, and what is in the list
    let page = |values: usize| {
        format!(
            "def page(r, n): answer(r, {{'tools': [{{'name': 'x', 'y': [0] * ({values} - 3)}}], \
             **({{'nextCursor': '1'}} if n == 0 else {{}})}})"
        )
    };
    let limits = Limits {
        answer_values: 2_000,
        ..limits()
    };
    let (_, tools) = listed(&Fixture::new(), &page(1_000), limits);
    assert_eq!(tools.unwrap(), 2);
    let (mut connection, tools) = listed(&Fixture::new(), &page(1_001), limits);
    let failure = tools.unwrap_err();
    assert!(failure.message.contains("2000 values"), "{failure:?}");
    still_usable(&mut connection, &failure);
}

#[test]
fn what_is_no_list_is_refused_and_the_connection_goes_on() {
    for (page, says) in [
        ("def page(r, n): answer(r, {})", "not a list"),
        ("def page(r, n): answer(r, {'tools': {}})", "not a list"),
        (
            "def page(r, n): say({'jsonrpc': '2.0', 'id': r['id'], \
             'error': {'code': -32601, 'message': 'no tools here'}})",
            "no tools here",
        ),
    ] {
        let (mut connection, tools) = listed(&Fixture::new(), page, limits());
        let failure = tools.unwrap_err();
        assert!(failure.message.contains(says), "{failure:?}");
        still_usable(&mut connection, &failure);
    }
}

#[test]
fn a_lost_list_ends_the_connection() {
    // One page after the other, each in time, and never the last
    let slow =
        "def page(r, n): time.sleep(0.2); answer(r, {'tools': [], 'nextCursor': str(n + 1)})";
    for page in [slow, "def page(r, n): os._exit(0)"] {
        let fixture = Fixture::new();
        let limits = Limits {
            start: Duration::from_secs(3),
            ..impatient()
        };
        let since = Instant::now();
        let (mut connection, tools) = listed(&fixture, page, limits);
        let failure = tools.unwrap_err();
        assert!(failure.connection_ended, "{failure:?}");
        assert!(since.elapsed() < Duration::from_secs(12), "{page}");
        fixture.nothing_is_left();
        let after = call(&mut connection, json!({})).unwrap_err();
        assert!(after.connection_ended && !after.may_have_run, "{after:?}");
    }
}
