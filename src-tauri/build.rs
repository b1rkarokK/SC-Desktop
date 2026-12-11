fn main() {
    tauri_build::build();
    // Cargo may retain a build-script fingerprint after generated files were
    // removed from a reused target directory. Missing ACL data otherwise builds
    // successfully with no permissions and the UI fails on its first listen().
    let out=std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for name in ["acl-manifests.json","capabilities.json"] {
        let path=out.join(name);
        assert!(path.is_file(),"Tauri generated ACL file is missing: {}",path.display());
        println!("cargo:rerun-if-changed={}",path.display());
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref()==Ok("windows") {
        // Standalone GUI probes need the same common-controls activation as
        // the application executable; otherwise TaskDialogIndirect fails to load.
        let manifest=std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("examples/windows.manifest");
        println!("cargo:rerun-if-changed={}",manifest.display());
        println!("cargo:rustc-link-arg-examples=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-examples=/MANIFESTINPUT:{}",manifest.display());
    }
}
