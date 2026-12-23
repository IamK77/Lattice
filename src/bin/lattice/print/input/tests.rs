use super::*;

/// As much as asked for, one byte at a time never being the point.
fn bytes(count: usize) -> impl Read + Send + 'static {
    std::io::repeat(b'x').take(count as u64)
}

#[test]
fn the_limit_is_exact() {
    for (count, fits) in [(LIMIT - 1, true), (LIMIT, true), (LIMIT + 1, false)] {
        let read = read(bytes(count), || {});
        assert_eq!(read.is_ok(), fits, "{count}");
        assert!(read.is_err() || read.unwrap().len() == count);
    }
    // One that never ends is given up on, not collected
    assert!(read(std::io::repeat(b'x'), || {}).is_err());
}

#[test]
fn what_is_not_text_or_cannot_be_read_is_an_error() {
    assert!(read(&[0xff_u8][..], || {}).unwrap_err().contains("UTF-8"));
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("unplugged"))
        }
    }
    assert!(read(Broken, || {}).unwrap_err().contains("unplugged"));
}

#[test]
fn the_piped_part_is_marked_only_next_to_a_task() {
    let task = |argument: Option<&str>, piped: Option<&str>| {
        task(argument.map(str::to_string), piped.map(str::to_string))
    };
    assert_eq!(task(Some("a"), None).unwrap(), "a");
    assert_eq!(task(Some("a"), Some(" \n")).unwrap(), "a");
    assert_eq!(task(None, Some("/skill b\n")).unwrap(), "/skill b\n");
    assert_eq!(
        task(Some("a"), Some("b\n\n")).unwrap(),
        "a\n\n<stdin>\nb\n</stdin>"
    );
    for nothing in [
        (None, None),
        (None, Some("")),
        (Some(""), None),
        (Some(" "), Some("b")),
    ] {
        assert!(task(nothing.0, nothing.1).is_err(), "{nothing:?}");
    }
}
