//! The engine we fetch for ourselves, with a small archive in place of it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use litedroid_engine::own::{self, BUILD};
use litedroid_engine::{Engine, GoogleEngine};

struct Lab(PathBuf);

impl Lab {
    fn new(name: &str) -> Self {
        let root = env::temp_dir().join(format!("litedroid-own-{name}-{}", std::process::id()));
        fs::create_dir_all(root.join("emulator/lib64")).unwrap();
        fs::write(root.join("emulator/emulator.exe"), "program").unwrap();
        fs::write(root.join("emulator/lib64/some.dll"), "library").unwrap();
        Self(root)
    }

    /// An archive like the one of Google, and its sum.
    fn archive(&self) -> (PathBuf, String) {
        let archive = self.0.join("engine.zip");
        let tar = PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32/tar.exe");
        let made = Command::new(tar)
            .args(["-a", "-c", "-f"])
            .arg(&archive)
            .arg("-C")
            .arg(&self.0)
            .arg("emulator")
            .status();
        assert!(made.unwrap().success());
        let sum = own::sum_of(&archive).unwrap();
        (archive, sum)
    }

    fn engines(&self) -> PathBuf {
        self.0.join("engine")
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn builds(engines: &Path) -> Vec<Option<u32>> {
    GoogleEngine::new(PathBuf::from("no-sdk")).with_own(engines.to_path_buf()).builds()
}

#[test]
fn an_engine_of_our_own_goes_first_and_the_other_one_stays() {
    let lab = Lab::new("place");
    let (archive, sum) = lab.archive();
    assert_eq!(builds(&lab.engines()), [None]);
    own::place(&archive, &sum, &lab.engines()).unwrap();
    assert_eq!(builds(&lab.engines()), [Some(BUILD), None]);
    let folder = lab.engines().join(BUILD.to_string());
    assert_eq!(fs::read_to_string(folder.join("lib64/some.dll")).unwrap(), "library");
    own::place(&archive, &sum, &lab.engines()).unwrap();
    assert_eq!(fs::read_dir(lab.engines()).unwrap().count(), 1, "nothing is left lying around");
}

#[test]
fn a_damaged_archive_is_not_unpacked() {
    let lab = Lab::new("damaged");
    let (archive, sum) = lab.archive();
    let mut bytes = fs::read(&archive).unwrap();
    bytes[40] ^= 1;
    fs::write(&archive, bytes).unwrap();
    let refused = own::place(&archive, &sum, &lab.engines()).unwrap_err();
    assert!(refused.to_string().contains("damaged"), "{refused}");
    assert_eq!(builds(&lab.engines()), [None]);
}

#[test]
fn an_engine_in_use_is_not_torn_apart() {
    let lab = Lab::new("remove");
    let (archive, sum) = lab.archive();
    own::remove(&lab.engines()).unwrap();
    own::place(&archive, &sum, &lab.engines()).unwrap();
    let library = lab.engines().join(BUILD.to_string()).join("lib64/some.dll");
    let used = fs::File::open(&library).unwrap();
    assert!(own::remove(&lab.engines()).unwrap_err().to_string().contains("in use"));
    drop(used);
    assert_eq!(builds(&lab.engines()), [Some(BUILD), None]);
    assert!(library.is_file());
    own::remove(&lab.engines()).unwrap();
    assert_eq!(builds(&lab.engines()), [None]);
}

#[test]
fn the_licence_is_accepted_by_the_user_and_not_by_us() {
    let lab = Lab::new("licence");
    let licences = lab.0.join("licenses");
    fs::create_dir_all(&licences).unwrap();
    assert!(!own::is_licensed(&lab.0));
    fs::write(licences.join("android-sdk-preview-license"), "\nsome other text").unwrap();
    assert!(!own::is_licensed(&lab.0));
    let refused = own::install(&lab.0, &lab.engines(), &|_| {}).unwrap_err();
    assert!(refused.to_string().contains("sdkmanager --licenses"), "{refused}");
    assert!(!lab.engines().exists());
    let accepted = "\n84831b9409646a918e30573bab4c9c91346d8abd";
    fs::write(licences.join("android-sdk-preview-license"), accepted).unwrap();
    assert!(own::is_licensed(&lab.0));
}
