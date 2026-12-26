//! Signs releases for the test of the helper. Its keys are thrown away after the test.
//!
//! `test_release <folder> <image> <name>=<digest>...` writes `root.json` and one bundle `<name>/incoming` for each
//! digest. Every bundle has the same version of the server.

#[path = "../tests/common/publisher.rs"]
mod publisher;

use std::path::Path;

use publisher::{Bundle, Publisher, manifest};
use serde_json::json;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let [folder, image, releases @ ..] = arguments.as_slice() else {
        panic!("usage: test_release <folder> <image> <name>=<digest>...");
    };
    let (folder, publisher) = (Path::new(folder), Publisher::new().await);
    std::fs::copy(publisher.root(1), folder.join("root.json")).unwrap();
    for (version, release) in (1..).zip(releases) {
        let (name, digest) = release.split_once('=').unwrap();
        let mut manifest = manifest();
        manifest["images"] = json!([{ "name": image, "digest": digest }]);
        manifest["migrations"] = json!([{ "number": 2, "recoverable": true }]);
        std::fs::create_dir_all(folder.join(name)).unwrap();
        publisher
            .publish(
                &folder.join(name),
                Bundle {
                    manifest,
                    ..Bundle::new(version)
                },
            )
            .await;
    }
}
