use std::fs;
use std::path::PathBuf;

use litedroid_images::{Entry, Image, installed};
use litedroid_profiles::builtin;

struct FakeSdk(PathBuf);

impl FakeSdk {
    fn new(test: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("litedroid-images-{test}-{}", std::process::id()));
        let image = root.join("system-images/android-37.2/google_apis/x86_64");
        fs::create_dir_all(&image).unwrap();
        fs::write(image.join("system.img"), b"").unwrap();
        fs::write(image.join("ramdisk.img"), b"STOCK").unwrap();
        let prop = "ro.x=1\nro.system.build.fingerprint=google/generic/generic:17/TEST.1/42:userdebug/dev-keys\n";
        fs::write(image.join("build.prop"), prop).unwrap();
        Self(root)
    }
}

impl Drop for FakeSdk {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn overlay_for_pixel8(test: &str) -> String {
    let sdk = FakeSdk::new(test);
    let profile = builtin().into_iter().find(|p| p.device.id == "pixel8").unwrap();
    let bytes = Image::find(&sdk.0, 17).unwrap().ramdisk_for(&profile, Vec::new(), &[]).unwrap();
    // The archive is stored uncompressed, so its text can be read directly.
    String::from_utf8_lossy(bytes.strip_prefix(b"STOCK").unwrap()).into_owned()
}

#[test]
fn ramdisk_is_stock_copy_plus_androids_own_debug_files() {
    let text = overlay_for_pixel8("ramdisk");
    // init only reads adb_debug.prop when the first file exists.
    for name in ["force_debuggable\0", "adb_debug.prop\0", "TRAILER!!!\0"] {
        assert!(text.contains(name), "{name}");
    }
}

#[test]
fn every_partition_reports_the_same_phone() {
    let text = overlay_for_pixel8("partitions");
    let print = "google/shiba/shiba:17/TEST.1/42:userdebug/dev-keys";
    for part in ["system", "system_ext", "system_dlkm", "vendor", "vendor_dlkm", "odm", "product"] {
        assert!(text.contains(&format!("ro.product.{part}.model=Pixel 8\n")), "{part}");
        assert!(text.contains(&format!("ro.{part}.build.fingerprint={print}\n")), "{part}");
    }
    assert!(text.contains("ro.product.board=shiba\n"));
    assert!(text.contains("ro.soc.model=Tensor G3\n"));
    assert!(text.contains("ro.build.display.id=TEST.1\n"));
    // What was printed on the box, for `MemoryInfo.advertisedMem`.
    assert!(text.contains("ro.boot.ddr_size=8GB\n"));
}

#[test]
fn security_properties_are_left_alone() {
    let text = overlay_for_pixel8("security");
    for name in ["ro.debuggable", "ro.adb.secure", "ro.secure", "verifiedboot"] {
        assert!(!text.contains(name), "{name}");
    }
}

#[test]
fn missing_image_tells_how_to_install_it() {
    let sdk = FakeSdk::new("missing");
    let message = Image::find(&sdk.0, 16).unwrap_err().to_string();
    assert!(message.contains("system-images;android-36.1;google_apis;x86_64"), "{message}");
}

#[test]
fn unknown_version_lists_the_known_ones() {
    let sdk = FakeSdk::new("unknown");
    let message = Image::find(&sdk.0, 3).unwrap_err().to_string();
    assert!(message.contains("14, 15, 16, 17"), "{message}");
}

#[test]
fn lists_installed_versions() {
    let sdk = FakeSdk::new("list");
    assert_eq!(installed(&sdk.0), vec![(14, false), (15, false), (16, false), (17, true)]);
}

/// A ramdisk packed like Android's, with this table of mounts in it.
fn stock(table: &str) -> Vec<u8> {
    let mut archive = Vec::new();
    for (name, data) in [("first_stage_ramdisk/fstab.ranchu", table), ("TRAILER!!!", "")] {
        let sizes = format!("{:08x}{}{:08x}{:08x}", data.len(), "0".repeat(32), name.len() + 1, 0);
        archive.extend(format!("070701{}{sizes}{name}\0", "0".repeat(48)).bytes());
        archive.resize(archive.len().next_multiple_of(4), 0);
        archive.extend(data.bytes());
        archive.resize(archive.len().next_multiple_of(4), 0);
    }
    let rest = archive.len() - 15;
    let mut block = vec![0xf0];
    block.resize(1 + rest / 255, 0xff);
    block.push((rest % 255) as u8);
    block.extend(archive);
    [&0x184C_2102_u32.to_le_bytes()[..], &(block.len() as u32).to_le_bytes(), &block].concat()
}

#[test]
fn files_of_ours_are_laid_over_those_of_android() {
    let sdk = FakeSdk::new("laid");
    let ramdisk = sdk.0.join("system-images/android-37.2/google_apis/x86_64/ramdisk.img");
    let stock = stock("vendor /vendor erofs ro first_stage_mount\n");
    let profile = &builtin()[0];
    let made = || {
        let extra = vec![
            Entry { path: "first_stage.sh", data: b"PROGRAM", is_link: false },
            Entry { path: "system/bin/sh", data: b"/first_stage.sh", is_link: true },
        ];
        let laid = [("/metadata/ours", "/vendor/etc")];
        let bytes = Image::find(&sdk.0, 17).unwrap().ramdisk_for(profile, extra, &laid).unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    // One that nobody knows stays without them, and the phone works all the same.
    assert!(!made().contains("PROGRAM"));

    fs::write(ramdisk, &stock).unwrap();
    let text = made();
    let table = "vendor /vendor erofs ro first_stage_mount\n\
                 overlay /vendor/etc overlay ro,lowerdir=/metadata/ours:/vendor/etc \
                 wait,first_stage_mount\n";
    assert!(text.contains(table), "{text}");
    let mode = |name: &str| {
        let at = text.find(&format!("{name}\0")).unwrap();
        &text[at - 110 + 14..at - 110 + 22]
    };
    assert_eq!(mode("first_stage.sh"), "000081ed"); // a program
    assert_eq!(mode("system/bin/sh"), "0000a1ff"); // a link
    assert_eq!(mode("system/bin"), "000041ed"); // a folder
}

#[test]
fn an_app_may_use_as_much_memory_as_on_a_real_phone() {
    assert!(overlay_for_pixel8("heap").contains("dalvik.vm.heapgrowthlimit=256m\n"));
}
