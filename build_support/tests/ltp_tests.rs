//! `LAZYOS_LTP=1` (tools/ltp/README.md): the staged tree lands at `fhs::share::LTP`, its programs
//! executable and its lists not.

use crate::ltp_embed::place;
use crate::os_image::OsFiles;

#[test]
fn the_staged_tree_lands_with_executable_programs() {
    let dir = std::env::temp_dir().join(format!("ltp-embed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for name in [
        "tests.list",
        "testcases/bin/abort01",
        "testcases/data/chdir01/text",
    ] {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, name).unwrap();
    }
    let mut files = OsFiles::default();
    place(&mut files, &dir, fhs::share::LTP, 0o644);
    let _ = std::fs::remove_dir_all(&dir);

    let placed: Vec<(String, u16)> = files
        .files()
        .iter()
        .map(|file| (file.path.clone(), file.mode))
        .collect();
    let at = |name: &str| {
        let path = format!("{}/{name}", fhs::share::LTP);
        placed
            .iter()
            .find(|(placed, _)| placed.trim_start_matches('/') == path.trim_start_matches('/'))
            .map(|(_, mode)| *mode)
    };
    assert_eq!(placed.len(), 3);
    assert_eq!(at("tests.list"), Some(0o644));
    assert_eq!(at("testcases/bin/abort01"), Some(0o755));
    assert_eq!(at("testcases/data/chdir01/text"), Some(0o755));
}
