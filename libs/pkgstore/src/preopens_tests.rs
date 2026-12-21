use super::*;
use alloc::format;

const INSTALL: &str = "/apps/os.lazy.paint/1.0.0-0123abcd";
const HOME: &str = "/home/user";

/// A volume where `dirs` are directories, `files` files, and nothing else is.
fn volume<'a>(dirs: &'a [&'a str], files: &'a [&'a str]) -> impl Fn(&str) -> Node + 'a {
    move |path| {
        if dirs.contains(&path) {
            Node::Dir
        } else if files.contains(&path) {
            Node::File
        } else {
            Node::Missing
        }
    }
}

fn paths(found: &Preopens) -> Vec<&str> {
    found.paths.iter().map(String::as_str).collect()
}

#[test]
fn an_app_without_files_gets_its_install_directory_only() {
    let found = derive::<&str>(INSTALL, Some(HOME), &[], volume(&[], &[])).unwrap();
    assert_eq!(paths(&found), [INSTALL]);
    assert!(found.missing.is_empty());
}

#[test]
fn home_rules_expand_and_a_trailing_star_names_the_directory() {
    let rules = ["read:$HOME/Pictures/*", "write:$HOME/.apps/os.lazy.paint"];
    let dirs = ["/home/user/Pictures", "/home/user/.apps/os.lazy.paint"];
    let found = derive(INSTALL, Some(HOME), &rules, volume(&dirs, &[])).unwrap();
    assert_eq!(paths(&found), [INSTALL, dirs[0], dirs[1]]);
}

#[test]
fn a_file_rule_preopens_its_directory() {
    let found = derive(
        INSTALL,
        Some(HOME),
        &["read:/proc/version"],
        volume(&[], &["/proc/version"]),
    )
    .unwrap();
    assert_eq!(paths(&found), [INSTALL, "/proc"]);
}

#[test]
fn a_missing_path_is_left_out_and_said() {
    let found = derive(INSTALL, Some(HOME), &["read:$HOME/Music"], volume(&[], &[])).unwrap();
    assert_eq!(paths(&found), [INSTALL]);
    assert_eq!(found.missing, ["/home/user/Music"]);
}

#[test]
fn a_home_rule_without_a_home_names_nothing() {
    let found = derive(
        INSTALL,
        None,
        &["read:$HOME/Music"],
        volume(&["/Music"], &[]),
    )
    .unwrap();
    assert_eq!(paths(&found), [INSTALL]);
    assert_eq!(found.missing, ["read:$HOME/Music"]);
}

#[test]
fn repeated_directories_are_listed_once_and_nested_ones_kept() {
    let rules = [
        "read:/docs/os",
        "read:/docs",
        "write:/docs/os",
        "read:/docs/apps",
    ];
    let dirs = ["/docs", "/docs/os", "/docs/apps"];
    let found = derive(INSTALL, Some(HOME), &rules, volume(&dirs, &[])).unwrap();
    assert_eq!(paths(&found), [INSTALL, "/docs/os", "/docs", "/docs/apps"]);
    // A rule over the whole of /apps keeps the install directory: the
    // child may open it and not /apps.
    let found = derive(
        INSTALL,
        Some(HOME),
        &["read:/apps"],
        volume(&["/apps"], &[]),
    )
    .unwrap();
    assert_eq!(paths(&found), [INSTALL, "/apps"]);
}

#[test]
fn a_sibling_with_a_common_prefix_is_not_covered() {
    let dirs = ["/docs", "/docsextra"];
    let found = derive(
        INSTALL,
        Some(HOME),
        &["read:/docs", "read:/docsextra"],
        volume(&dirs, &[]),
    )
    .unwrap();
    assert_eq!(paths(&found), [INSTALL, "/docs", "/docsextra"]);
}

#[test]
fn malformed_rules_and_paths_are_refused() {
    let any = volume(&["/x"], &[]);
    for rule in [
        "read:/a/../b",
        "read:relative",
        "exec:/x",
        "read:/a/*/b",
        "read:/home/user/x",
    ] {
        assert_eq!(
            derive(INSTALL, Some(HOME), &[rule], &any),
            Err(PreopenError::Rule(String::from(rule))),
            "{rule}"
        );
    }
    for bad in ["apps/x", "/apps/../x", "/apps/x/", "/apps//x", ""] {
        assert!(matches!(
            derive::<&str>(bad, Some(HOME), &[], &any),
            Err(PreopenError::NotNormal(_))
        ));
    }
}

#[test]
fn a_home_not_in_normal_form_is_no_home() {
    let any = volume(&["/x"], &[]);
    for bad in ["home/user", "/home/../x", "/home/user/", "/home//user", ""] {
        // A package without a $HOME rule launches as before.
        let found = derive::<&str>(INSTALL, Some(bad), &["read:/x"], &any).unwrap();
        assert_eq!(paths(&found), [INSTALL, "/x"], "{bad:?}");
        // A $HOME rule names nothing and is reported missing.
        let found = derive(INSTALL, Some(bad), &["read:$HOME/x"], &any).unwrap();
        assert_eq!(paths(&found), [INSTALL], "{bad:?}");
        assert_eq!(found.missing, [String::from("read:$HOME/x")], "{bad:?}");
    }
}

#[test]
fn past_the_kernel_limits_the_launch_is_refused() {
    let dirs: Vec<String> = (0..COUNT_MAX).map(|n| format!("/d{n}")).collect();
    let dir_refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
    let rules: Vec<String> = dirs.iter().map(|dir| format!("read:{dir}")).collect();
    // The install directory and eight more: nine.
    assert_eq!(
        derive(INSTALL, Some(HOME), &rules, volume(&dir_refs, &[])),
        Err(PreopenError::TooMany)
    );
    // Seven fit beside it.
    assert!(derive(INSTALL, Some(HOME), &rules[..7], volume(&dir_refs, &[])).is_ok());
    // Long paths: a few overflow the block.
    let long: Vec<String> = (0..4).map(|n| format!("/{}{n}", "a".repeat(250))).collect();
    let long_refs: Vec<&str> = long.iter().map(String::as_str).collect();
    let rules: Vec<String> = long.iter().map(|dir| format!("read:{dir}")).collect();
    assert_eq!(
        derive(INSTALL, Some(HOME), &rules, volume(&long_refs, &[])),
        Err(PreopenError::TooMany)
    );
}

#[test]
fn every_derived_path_is_one_the_kernel_takes() {
    let rules = [
        "read:/proc/version",
        "read:$HOME/Pictures/*",
        "read:/docs/os",
    ];
    let found = derive(
        INSTALL,
        Some("/"),
        &rules,
        volume(&["/Pictures", "/docs/os"], &["/proc/version"]),
    )
    .unwrap();
    assert_eq!(paths(&found), [INSTALL, "/proc", "/Pictures", "/docs/os"]);
    assert!(found.paths.iter().all(|path| normal(path)));
}

#[test]
fn the_limits_are_the_kernel_interface_s() {
    assert_eq!(COUNT_MAX, lazyos_sys::spawn::SPAWN_PREOPENS_MAX);
    assert_eq!(BLOCK_MAX, lazyos_sys::spawn::SPAWN_PREOPENS_BLOCK_MAX);
}

#[test]
fn many_rules_soak() {
    // Every combination of a few rules over a small volume stays within
    // the limits or is refused, and never lists a directory twice.
    let pool = [
        "read:/a",
        "read:/a/b",
        "read:/c",
        "read:/c/d/e",
        "read:$HOME/x",
        "read:/f",
    ];
    let dirs = ["/a", "/a/b", "/c", "/c/d/e", "/home/user/x"];
    for mask in 0u32..(1 << pool.len()) {
        let rules: Vec<&str> = (0..pool.len())
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| pool[i])
            .collect();
        let found = derive(INSTALL, Some(HOME), &rules, volume(&dirs, &[])).unwrap();
        for (i, outer) in found.paths.iter().enumerate() {
            for (j, inner) in found.paths.iter().enumerate() {
                assert!(i == j || inner != outer, "{inner} twice");
            }
        }
        assert_eq!(
            found.missing.contains(&String::from("/f")),
            rules.contains(&"read:/f")
        );
    }
}

#[test]
fn a_file_directly_under_the_root_is_refused() {
    let refused = derive(INSTALL, Some(HOME), &["read:/f"], volume(&[], &["/f"]));
    assert_eq!(refused, Err(PreopenError::Root(String::from("/f"))));
    // A home at / makes $HOME/f the same file.
    let refused = derive(INSTALL, Some("/"), &["read:$HOME/f"], volume(&[], &["/f"]));
    assert_eq!(refused, Err(PreopenError::Root(String::from("/f"))));
}

#[test]
fn display_names_the_problem() {
    assert!(format!("{}", PreopenError::TooMany).contains("8"));
    assert!(format!("{}", PreopenError::Rule(String::from("x"))).contains("\"x\""));
}

#[test]
fn a_builtin_gets_the_directories_its_row_names_that_exist() {
    let node = volume(&[HOME, "/apps", "/system/etc"], &["/system/etc/passwd"]);
    let dirs = [
        Some(HOME),
        Some("/apps"),
        Some("/system/share"),
        Some("/system/etc"),
    ];
    let found = fixed(dirs, &node).unwrap();
    assert_eq!(paths(&found), [HOME, "/apps", "/system/etc"]);
    assert_eq!(found.missing, ["/system/share"]);
    // No home in the session: said, not guessed; a file is no directory.
    let found = fixed([None, Some("/system/etc/passwd"), Some("/apps")], &node).unwrap();
    assert_eq!(paths(&found), ["/apps"]);
    assert_eq!(found.missing, ["$HOME", "/system/etc/passwd"]);
    // A directory named twice is opened once.
    let found = fixed([Some("/apps"), Some("/apps")], &node).unwrap();
    assert_eq!(paths(&found), ["/apps"]);
}

#[test]
fn a_builtin_never_gets_the_root_or_a_path_out_of_normal_form() {
    let node = volume(&["/", "/apps", "/apps/../system"], &[]);
    assert_eq!(
        fixed([Some("/")], &node),
        Err(PreopenError::Root(String::from("/")))
    );
    for bad in [
        "apps",
        "/apps/",
        "/apps/../system",
        "/apps//x",
        "/./apps",
        "",
    ] {
        assert!(
            matches!(fixed([Some(bad)], &node), Err(PreopenError::NotNormal(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn a_builtin_past_the_spawn_limits_is_refused() {
    let many: Vec<String> = (0..=COUNT_MAX).map(|n| format!("/d{n}")).collect();
    let found = fixed(many.iter().map(|path| Some(path.as_str())), |_| Node::Dir);
    assert_eq!(found, Err(PreopenError::TooMany));
    let long = format!("/{}", "x".repeat(BLOCK_MAX));
    assert_eq!(
        fixed([Some(long.as_str())], |_| Node::Dir),
        Err(PreopenError::TooMany)
    );
    let fit: Vec<String> = (0..COUNT_MAX).map(|n| format!("/d{n}")).collect();
    let found = fixed(fit.iter().map(|path| Some(path.as_str())), |_| Node::Dir).unwrap();
    assert_eq!(found.paths.len(), COUNT_MAX);
}
