//! The log of `fprime-gk run` when standard error is not read. One log per process, so one test.

use groundkit_core::{err, start_log, Status};
use std::io::{BufRead, BufReader};

/// Nothing is read at first: writing the log holds nobody up, what is dropped is counted in the status, and
/// the log says how many lines are missing where they are missing once it is read again.
#[test]
fn a_log_that_is_not_read_drops_lines_counts_them_and_holds_nobody_up() {
    let (reader, writer) = std::io::pipe().unwrap();
    start_log(writer).unwrap();
    let status = Status::default();
    let dropped = || status.snapshot()["counters"]["log_lines_dropped"].as_u64();

    err!("line 0");
    let mut log = BufReader::new(reader).lines().map(Result::unwrap);
    assert_eq!(log.next().unwrap(), "line 0");
    assert_eq!((dropped(), status.snapshot()["warnings"].as_array().unwrap().len()), (None, 0));

    // More than a pipe and the queue hold.
    let mut sent = 0;
    while dropped().unwrap_or(0) < 1000 {
        sent += 1;
        err!("line {sent}");
    }
    let missing = dropped().unwrap();
    assert!(status.snapshot()["warnings"][0].as_str().unwrap().contains("log_lines_dropped"));

    // Every line sent is read, or is one of those the log says are missing at that place.
    let (mut accounted, mut said) = (0, 0);
    while accounted < sent {
        let line = log.next().unwrap();
        match line.strip_prefix("warning: ").and_then(|rest| rest.split_once(" log lines were dropped here")) {
            Some((lines, _)) => {
                let lines: u64 = lines.parse().unwrap();
                (accounted, said) = (accounted + lines, said + lines);
            }
            None => {
                accounted += 1;
                assert_eq!(line, format!("line {accounted}"));
            }
        }
    }
    assert_eq!((accounted, said), (sent, missing));
    err!("read again");
    assert_eq!(log.next().unwrap(), "read again");
    assert_eq!(dropped(), Some(missing));
}
