use netnexus_transfer_fs::Root;
use std::fs;
use tokio::io::AsyncWriteExt;

#[tokio::test]
async fn incomplete_upload_is_private_and_cannot_replace_the_original() {
    let temp = tempfile::tempdir().unwrap();
    let root = Root::open_canonical(temp.path().canonicalize().unwrap())
        .await
        .unwrap();
    let path = temp.path().join("file");
    fs::write(&path, b"old").unwrap();
    let mut upload = root.upload("/file").await.unwrap();
    upload.file.write_all(b"unfinished").await.unwrap();
    assert_eq!(root.list("/").await.unwrap().len(), 1);
    drop(upload);
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    let mut upload = root.upload("file").await.unwrap();
    upload.file.write_all(b"new").await.unwrap();
    upload.commit().await.unwrap();
    assert_eq!(fs::read(path).unwrap(), b"new");
    for path in [
        "../out",
        "/dir/../../out",
        "C:\\out",
        "/",
        ".netnexus-upload-test",
    ] {
        assert!(root.upload(path).await.is_err());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn links_cannot_redirect_file_or_directory_operations() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("file");
    fs::write(&file, b"private").unwrap();
    symlink(&file, path.join("link")).unwrap();
    symlink(outside.path(), path.join("dir")).unwrap();
    let root = Root::open_canonical(path.clone()).await.unwrap();
    assert!(Root::open_canonical(path.join("dir")).await.is_err());
    for name in ["link", "dir/file"] {
        assert!(root.read(name).await.is_err());
        assert!(root.upload(name).await.is_err());
    }
    assert!(root.list("dir").await.is_err());
    assert!(root.create_dir("dir/new").await.is_err());
    assert!(root.remove_file("dir/file").await.is_err());
    assert_eq!(fs::read(file).unwrap(), b"private");
}
