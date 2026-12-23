use super::*;

#[test]
fn stamps_minted_back_to_back_never_repeat() {
    let stamps: Vec<u64> = (0..10_000).map(|_| unique_nanos()).collect();
    assert!(stamps.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn detects_windowsapps_install() {
    assert!(path_is_packaged(Path::new(
        r"C:\Program Files\WindowsApps\Octa_1.2.3.0_x64__abc123\octa.exe"
    )));
}

#[test]
fn ignores_non_store_paths() {
    assert!(!path_is_packaged(Path::new(
        r"C:\Program Files\Octa\octa.exe"
    )));
    assert!(!path_is_packaged(Path::new(
        r"C:\Users\me\Downloads\octa.exe"
    )));
    assert!(!path_is_packaged(Path::new("/usr/local/bin/octa")));
}

#[test]
fn matching_is_case_insensitive() {
    assert!(path_is_packaged(Path::new(
        r"C:\Program Files\windowsapps\Octa\octa.exe"
    )));
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
#[test]
fn a_comma_in_a_name_does_not_split_the_list_dbus_send_reads() {
    assert_eq!(
        show_items_arg(Path::new("/data/a, b.csv")).as_deref(),
        Some("array:string:file:///data/a%2C%20b.csv")
    );
    assert_eq!(show_items_arg(Path::new("relative.csv")), None);
}

#[test]
fn file_manager_target_is_the_directory_itself_and_not_a_regular_file() {
    let parent = tempfile::tempdir().unwrap();
    let folder = parent.path().join("- Leads & Vertrieb");
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(file_manager_directory(&folder).unwrap(), folder);
    let file = folder.join("Leads.csv");
    std::fs::write(&file, b"name\nExample\n").unwrap();
    assert_eq!(
        file_manager_directory(&file).unwrap_err().kind(),
        std::io::ErrorKind::NotADirectory
    );
    assert_eq!(
        file_manager_directory(&folder.join("gone"))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound
    );
}

#[cfg(unix)]
#[test]
fn folder_opener_receives_one_literal_argument_and_forwards_nonzero_exit() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("- Leads & Vertrieb");
    std::fs::create_dir(&folder).unwrap();
    let opener = dir.path().join("mock file manager");
    let script = b"#!/bin/sh\n[ \"$#\" = 1 ] && [ -d \"$1\" ] && [ \"${1##*/}\" = '- Leads & Vertrieb' ] || exit 17\nexit 0\n";
    std::fs::write(&opener, script).unwrap();
    std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o700)).unwrap();
    run_folder_opener(&opener, &folder).unwrap();
    let err = run_folder_opener(&opener, &folder.join("gone")).unwrap_err();
    assert!(err.to_string().contains("17"), "{err}");
}

#[test]
fn a_tool_installed_as_cmd_is_started_by_that_name() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    for (folder, file) in [(&a, "az.cmd"), (&a, "both.cmd"), (&b, "both.exe")] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join(file), "").unwrap();
    }
    let dirs = [a, b];
    assert_eq!(windows_tool_name("az", &dirs), "az.cmd");
    assert_eq!(windows_tool_name("both", &dirs), "both");
    // Not there at all: the bare name, so the error is "not found".
    assert_eq!(windows_tool_name("gcloud", &dirs), "gcloud");
}
