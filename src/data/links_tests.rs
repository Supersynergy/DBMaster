use super::*;

#[test]
fn plain_https_url() {
    assert_eq!(
        detect_url("https://example.com/path?q=1"),
        Some("https://example.com/path?q=1")
    );
}

#[test]
fn http_and_surrounding_whitespace_trimmed() {
    assert_eq!(detect_url("  http://a.b  "), Some("http://a.b"));
}

#[test]
fn scheme_is_case_insensitive() {
    assert_eq!(
        detect_url("HTTPS://Example.COM"),
        Some("HTTPS://Example.COM")
    );
}

#[test]
fn not_a_link() {
    assert_eq!(detect_url("see https://a.b for more"), None); // interior space
    assert_eq!(detect_url("ftp://a.b"), None); // wrong scheme
    assert_eq!(detect_url("example.com"), None); // no scheme
    assert_eq!(detect_url("https://"), None); // nothing after scheme
    assert_eq!(detect_url(""), None);
    assert_eq!(detect_url("hello world"), None);
}

#[test]
fn image_url_detected() {
    assert_eq!(
        detect_image_url("https://cdn.example.com/pics/item_1.webp"),
        Some("https://cdn.example.com/pics/item_1.webp")
    );
    assert_eq!(
        detect_image_url("  http://a.b/PICTURE.JPG?size=large  "),
        Some("http://a.b/PICTURE.JPG?size=large")
    );
    assert_eq!(
        detect_image_url("https://a.b/img.png#frag"),
        Some("https://a.b/img.png#frag")
    );
}

#[test]
fn non_image_url_rejected() {
    assert_eq!(detect_image_url("https://example.com/page.html"), None);
    assert_eq!(
        detect_image_url("https://example.com/download.cgi?id=4"),
        None
    );
    assert_eq!(detect_image_url("https://a.b/no-extension"), None);
    assert_eq!(detect_image_url("not a url.webp"), None);
    // Extension must be on the file name, not a path segment.
    assert_eq!(detect_image_url("https://a.b/images.v2/pic"), None);
    // bmp/avif are not decodable by the bundled image features.
    assert_eq!(detect_image_url("https://a.b/pic.bmp"), None);
    assert_eq!(detect_image_url("https://a.b/pic.avif"), None);
}

#[test]
fn image_cells_walks_rows_and_columns() {
    use crate::data::{CellValue, ColumnInfo, DataTable};
    let mut t = DataTable::empty();
    t.columns = vec![
        ColumnInfo {
            name: "id".into(),
            data_type: "Int64".into(),
        },
        ColumnInfo {
            name: "pic".into(),
            data_type: "Utf8".into(),
        },
    ];
    let s = |v: &str| CellValue::String(v.to_string());
    t.rows = vec![
        vec![CellValue::Int(1), s("https://a.b/one.webp")],
        vec![CellValue::Int(2), s("https://a.b/two.webp")],
        vec![CellValue::Int(3), s("https://a.b/page.html")],
    ];
    assert_eq!(image_cells(&t, &[0, 1, 2]), vec![(0, 1), (1, 1)]);
    // Filtered order is honoured: reversed rows walk reversed.
    assert_eq!(image_cells(&t, &[1, 0]), vec![(1, 1), (0, 1)]);
}

#[test]
fn lead_domains_open_with_https_and_keep_paths() {
    for (text, col, expected) in [
        (" shop.de ", "Domain", Some("https://shop.de")),
        (
            "müller.de/impressum?a=1#info",
            "Website",
            Some("https://müller.de/impressum?a=1#info"),
        ),
        (
            "www.example.org/",
            "Quelle",
            Some("https://www.example.org/"),
        ),
        ("report.xlsx", "Datei", None),
        ("someone@example.org", "Domain", None),
        ("host.de\\@other.de", "Domain", None),
        ("a..de", "Domain", None),
        ("javascript:foo.de", "Domain", None),
    ] {
        assert_eq!(cell_url(text, col).as_deref(), expected);
    }
}

#[test]
fn pictures_accept_explicit_local_and_query_references() {
    for v in [
        "/home/user/My photo.png",
        "./files/photo.jpeg",
        "photo.jpg",
        "file:///tmp/My%20Photo.webp",
        "file://localhost/tmp/name.png",
        "https://cdn.example.test/download?filename=My%20Photo.png",
        "https://cdn.example.test/image?fm=webp",
    ] {
        assert_eq!(detect_image_url(v), Some(v), "{v}");
    }
    for v in [
        "file://server/share/x.png",
        "file:////server/share.png",
        "https://looks-like-image.png",
        "ftp://test/photo.jpg",
    ] {
        assert_eq!(detect_image_url(v), None, "{v}");
    }
}

#[test]
fn file_path_absolute_home_and_uri() {
    let base = Some(Path::new("/data/tables"));
    assert_eq!(
        resolve_file_path("/tmp/pics/art.png", base),
        Some(PathBuf::from("/tmp/pics/art.png"))
    );
    assert_eq!(
        resolve_file_path("file:///tmp/My%20Photo.webp", base),
        Some(PathBuf::from("/tmp/My Photo.webp"))
    );
    if let Some(home) = std::env::home_dir() {
        assert_eq!(
            resolve_file_path("~/Downloads/report.pdf", base),
            Some(home.join("Downloads/report.pdf"))
        );
    }
}

#[test]
fn file_path_relative_needs_base_and_looks_like_a_path() {
    let base = Some(Path::new("/data/tables"));
    assert_eq!(
        resolve_file_path("report.pdf", base),
        Some(PathBuf::from("/data/tables/report.pdf"))
    );
    assert_eq!(
        resolve_file_path("images/photo.jpeg", base),
        Some(PathBuf::from("/data/tables/images/photo.jpeg"))
    );
    assert_eq!(
        resolve_file_path("../shared/data.csv", base),
        Some(PathBuf::from("/data/tables/../shared/data.csv"))
    );
    // Without a base a relative path means nothing.
    assert_eq!(resolve_file_path("report.pdf", None), None);
}

#[test]
fn file_path_rejects_links_prose_and_numbers() {
    let base = Some(Path::new("/data"));
    for v in [
        "https://example.com/x.png", // a link, handled elsewhere
        "ftp://host/file.bin",
        "//cdn.example.com/x.png",
        "3.14",
        "version 2",
        "and/or",
        "hello world",
        "see report.pdf for details", // not the whole cell
        "",
        "   ",
    ] {
        assert_eq!(resolve_file_path(v, base), None, "{v}");
    }
}

#[cfg(unix)]
#[test]
fn an_absolute_path_is_a_file() {
    assert_eq!(
        resolve_file_path("  /data/report.pdf ", None),
        Some(PathBuf::from("/data/report.pdf"))
    );
    // A folder counts too: Open hands it to the file manager.
    assert_eq!(
        resolve_file_path("/data", None),
        Some(PathBuf::from("/data"))
    );
}


#[cfg(windows)]
#[test]
fn a_drive_path_is_a_file() {
    assert_eq!(
        resolve_file_path(r"C:\data\sales.csv", None),
        Some(PathBuf::from(r"C:\data\sales.csv"))
    );
}


#[test]
fn a_relative_name_is_found_next_to_the_opened_file() {
    let base = Path::new("data");
    assert_eq!(
        resolve_file_path("images/photo.png", Some(base)),
        Some(base.join("images/photo.png"))
    );
    assert_eq!(
        resolve_file_path("my file.png", Some(base)),
        Some(base.join("my file.png"))
    );
    // `./` or `../` say "path" even without an extension.
    assert_eq!(
        resolve_file_path("../notes", Some(base)),
        Some(base.join("../notes"))
    );
    // Without a folder to start from, a bare name means nothing.
    assert_eq!(resolve_file_path("photo.png", None), None);
}


#[cfg(unix)]
#[test]
fn a_file_address_is_decoded() {
    assert_eq!(
        resolve_file_path("file:///data/a%20b.csv", None),
        Some(PathBuf::from("/data/a b.csv"))
    );
    assert_eq!(
        resolve_file_path("FILE:///data/x.csv", None),
        Some(PathBuf::from("/data/x.csv"))
    );
    // A file on another machine is no local path.
    assert_eq!(resolve_file_path("file://server/share/x.csv", None), None);
}


#[test]
fn a_home_path_starts_in_the_home_folder() {
    assert_eq!(
        resolve_file_path("~/Downloads/x.png", None),
        Some(crate::ssh::expand_home("~/Downloads/x.png"))
    );
}


#[test]
fn ordinary_text_is_no_file() {
    let base = Some(Path::new("data"));
    for text in [
        "",
        "   ",
        "3.14",
        "1.5e3",
        "and/or",
        "version 2",
        "Mr. Smith",
        "https://example.com/photo.png",
        "ftp://example.com/x.csv",
        "two\nlines.txt",
    ] {
        assert_eq!(resolve_file_path(text, base), None, "{text:?}");
    }
}


#[test]
fn a_path_in_quotes_is_the_path_inside_them() {
    let base = Path::new("/data");
    for text in [r#""images/a b.png""#, "'images/a b.png'"] {
        assert_eq!(
            resolve_file_path(text, Some(base)),
            Some(base.join("images/a b.png")),
            "{text}"
        );
    }
    // Only a matching pair is taken off.
    assert_eq!(resolve_file_path(r#""a.png'"#, None), None);
    assert_eq!(resolve_file_path(r#""""#, Some(base)), None);
}


#[test]
fn a_table_read_from_an_address_has_no_folder_for_relative_names() {
    let table = |source: &str| crate::data::DataTable {
        columns: vec![crate::data::ColumnInfo {
            name: "file".into(),
            data_type: "Utf8".into(),
        }],
        rows: vec![vec![crate::data::CellValue::String("images/a.png".into())]],
        source_path: Some(source.into()),
        ..crate::data::DataTable::empty()
    };
    assert_eq!(
        cell_file_path(&table("/data/list.csv"), 0, 0),
        Some(Path::new("/data").join("images/a.png"))
    );
    assert_eq!(
        cell_file_path(&table("s3://bucket/dir/list.csv"), 0, 0),
        None
    );
}
