use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=ios/Translate.swift");
    println!("cargo:rerun-if-changed=ios/Tuner.swift");
    println!("cargo:rerun-if-changed=ios/TunerAudio.swift");
    println!("cargo:rerun-if-changed=ios/TunerStream.swift");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("ios") {
        return;
    }
    let simulator = env::var("TARGET").is_ok_and(|target| target.ends_with("-sim"));
    let (sdk, triple) = if simulator {
        ("iphonesimulator", "arm64-apple-ios26.0-simulator")
    } else {
        ("iphoneos", "arm64-apple-ios26.0")
    };
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let library = out.join("liblectio_translate.a");
    let status = Command::new("xcrun")
        .args([
            "--sdk",
            sdk,
            "swiftc",
            "-parse-as-library",
            "-emit-library",
            "-static",
            "-O",
        ])
        .args(["-target", triple, "-module-name", "LectioTranslate", "-o"])
        .arg(&library)
        .args([
            "ios/Translate.swift",
            "ios/Tuner.swift",
            "ios/TunerAudio.swift",
            "ios/TunerStream.swift",
        ])
        .status()
        .expect("xcrun swiftc");
    assert!(status.success(), "swiftc failed to compile iOS components");
    let sdk_path = Command::new("xcrun")
        .args(["--sdk", sdk, "--show-sdk-path"])
        .output()
        .expect("xcrun --show-sdk-path");
    let sdk_path = String::from_utf8(sdk_path.stdout).expect("SDK path");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=lectio_translate");
    println!(
        "cargo:rustc-link-search=native={}/usr/lib/swift",
        sdk_path.trim()
    );
}
