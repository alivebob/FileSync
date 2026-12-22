fn main() {
    println!("cargo:rerun-if-changed=src/wpd.cpp");
    cc::Build::new()
        .cpp(true)
        .file("src/wpd.cpp")
        .flag("/EHsc")
        .flag("/std:c++17")
        .compile("filesync_wpd");
    for lib in [
        "PortableDeviceGuids",
        "ole32",
        "oleaut32",
        "uuid",
        "shell32",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
    tauri_build::build()
}
