//! Signs releases for the test of the helper. Its keys are thrown away after the test.
//!
//! `test_release <folder> <image> <name>=<digest>...` writes `root.json` and one bundle `<name>/incoming` for each
//! digest. Every bundle has the same version of the server.
//!
//! `test_release <folder> candidate <files>` signs the files of a release candidate, with its release manifest. It writes
//! `root.json`, the bundle `client` with a synthetic package, and three of the candidate: `candidate`, `foreign` with
//! keys that nobody trusts, and `expired`.

#[path = "../tests/common/publisher.rs"]
mod publisher;

use std::path::Path;

use publisher::{Bundle, DAY, Publisher, manifest};
use serde_json::json;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let [folder, image, releases @ ..] = arguments.as_slice() else {
        panic!("usage: test_release <folder> <image> <name>=<digest>... | candidate <files>");
    };
    let (folder, publisher) = (Path::new(folder), Publisher::new().await);
    std::fs::copy(publisher.root(1), folder.join("root.json")).unwrap();
    if let ("candidate", [files]) = (image.as_str(), releases) {
        let files = Path::new(files).canonicalize().unwrap();
        let candidate = || Bundle {
            candidate: Some(&files),
            ..Bundle::new(2)
        };
        // It signs with keys and a root of trust of its own.
        let stranger = Publisher::new().await;
        for (name, publisher, bundle) in [
            ("client", &publisher, Bundle::new(1)),
            ("candidate", &publisher, candidate()),
            ("foreign", &stranger, candidate()),
            ("expired", &publisher, Bundle { lasts: -DAY, ..candidate() }),
        ] {
            std::fs::create_dir_all(folder.join(name)).unwrap();
            publisher.publish(&folder.join(name), bundle).await;
        }
        return;
    }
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
