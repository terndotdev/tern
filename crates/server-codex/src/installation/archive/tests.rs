use super::*;

use flate2::{Compression, write::GzEncoder};

type Builder = tar::Builder<GzEncoder<File>>;

fn append(builder: &mut Builder, name: &str, kind: tar::EntryType, data: &[u8]) {
    let mut header = tar::Header::new_ustar();
    header.set_entry_type(kind);
    header.set_size(data.len() as u64);
    header.set_mode(0o755);
    builder.append_data(&mut header, name, data).unwrap();
}

fn package(write_entries: impl FnOnce(&mut Builder)) -> File {
    let file = tempfile::tempfile().unwrap();
    let mut builder = tar::Builder::new(GzEncoder::new(file, Compression::fast()));
    write_entries(&mut builder);
    let mut file = builder.into_inner().unwrap().finish().unwrap();
    file.rewind().unwrap();
    file
}

#[test]
fn extracts_package_with_local_mtime_headers() {
    let file = package(|builder| {
        let mtime = [("mtime", b"1793300583.4863377".as_slice())];
        builder.append_pax_extensions(mtime).unwrap();
        append(builder, "bin", tar::EntryType::Directory, b"");
        builder.append_pax_extensions(mtime).unwrap();
        append(builder, "bin/codex", tar::EntryType::Regular, b"fixture");
        append(
            builder,
            "codex-package.json",
            tar::EntryType::Regular,
            b"{}",
        );
    });
    let directory = tempfile::tempdir().unwrap();
    extract(file, directory.path()).unwrap();
    let executable = directory.path().join("bin/codex");
    assert_eq!(fs::read(&executable).unwrap(), b"fixture");
    assert_eq!(
        fs::read(directory.path().join("codex-package.json")).unwrap(),
        b"{}"
    );
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(executable).unwrap().permissions().mode() & 0o777,
            0o711
        );
    }
}

#[test]
fn rejects_malformed_or_unsupported_pax() {
    for (kind, record) in [
        (tar::EntryType::XHeader, b"".as_slice()),
        (tar::EntryType::XHeader, b"13 mtime=0\n"),
        (tar::EntryType::XHeader, b"11 mtime=x\n"),
        (tar::EntryType::XHeader, b"11 mtime=0."),
        (tar::EntryType::XHeader, b"12 mtime=0.\n"),
        (tar::EntryType::XHeader, b"10 path=x\n"),
        (tar::EntryType::XHeader, b"9 size=1\n"),
        (tar::EntryType::XHeader, b"11 mtime=0\n11 mtime=1\n"),
        (tar::EntryType::XHeader, &[b'0'; MAX_PAX_MTIME + 1]),
        (tar::EntryType::XGlobalHeader, b"11 mtime=0\n"),
    ] {
        let file = package(|builder| {
            append(builder, "@PaxHeader", kind, record);
            append(builder, "codex", tar::EntryType::Regular, b"fixture");
        });
        let directory = tempfile::tempdir().unwrap();
        assert!(
            matches!(extract(file, directory.path()), Err(Error::Archive)),
            "accepted {kind:?} {record:?}"
        );
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }
}

#[test]
fn local_mtime_does_not_bypass_path_or_duplicate_checks() {
    let directory = tempfile::tempdir().unwrap();
    let file = package(|builder| {
        builder
            .append_pax_extensions([("mtime", b"0".as_slice())])
            .unwrap();
        let mut header = tar::Header::new_ustar();
        header.as_mut_bytes()[..8].copy_from_slice(b"../codex");
        header.set_size(0);
        header.set_cksum();
        builder.append(&header, &b""[..]).unwrap();
    });
    assert!(matches!(
        extract(file, directory.path()),
        Err(Error::Archive)
    ));
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);

    let file = package(|builder| {
        append(builder, "codex", tar::EntryType::Regular, b"first");
        builder
            .append_pax_extensions([("mtime", b"0".as_slice())])
            .unwrap();
        append(builder, "codex", tar::EntryType::Regular, b"duplicate");
    });
    assert!(extract(file, directory.path()).is_err());
    assert_eq!(fs::read(directory.path().join("codex")).unwrap(), b"first");
}

#[test]
fn requires_each_mtime_header_to_describe_one_file_or_directory() {
    for next in [
        None,
        Some(tar::EntryType::XHeader),
        Some(tar::EntryType::Symlink),
    ] {
        let file = package(|builder| {
            append(
                builder,
                "@PaxHeader",
                tar::EntryType::XHeader,
                b"11 mtime=0\n",
            );
            if let Some(kind) = next {
                let data: &[u8] = if kind.is_pax_local_extensions() {
                    b"11 mtime=1\n"
                } else {
                    b""
                };
                append(builder, "next", kind, data);
            }
        });
        let directory = tempfile::tempdir().unwrap();
        assert!(matches!(
            extract(file, directory.path()),
            Err(Error::Archive)
        ));
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }
}
