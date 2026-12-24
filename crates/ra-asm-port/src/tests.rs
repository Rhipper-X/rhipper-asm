use std::path::PathBuf;

use crate::options::arguments;

#[test]
fn options_read_stats_and_entries() {
    let args = ["port", "--stats", "--entries", "out/entries.txt"].map(String::from);
    let options = arguments(&args).unwrap();
    assert!(options.stats);
    assert_eq!(options.entries, Some(PathBuf::from("out/entries.txt")));
    assert!(!options.headless);
}
