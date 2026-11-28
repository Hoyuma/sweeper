//! ビルド時に Windows マニフェストを埋め込む（ADR-0001）。
//! release は requireAdministrator、debug は asInvoker。

fn main() {
    let profile = std::env::var("PROFILE").unwrap_or_default();
    let manifest = if profile == "release" {
        include_str!("manifests/release.manifest")
    } else {
        include_str!("manifests/debug.manifest")
    };
    println!("cargo:rerun-if-changed=manifests");

    let windows = tauri_build::WindowsAttributes::new().app_manifest(manifest);
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
        .expect("tauri-build に失敗しました");
}
