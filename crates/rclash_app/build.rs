fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let resource = "resources/windows/rclash.rc";
    let icons = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/windows");
    println!("cargo:rerun-if-changed={resource}");
    println!("cargo:rerun-if-changed={icons}/rclash.ico");
    let version = env!("CARGO_PKG_VERSION");
    let numeric = version.split('-').next().unwrap_or(version);
    let defines = [
        format!("VERSION_TEXT=\"{version}\""),
        format!("VERSION_NUM={},0", numeric.replace('.', ",")),
    ];
    embed_resource::compile_for(
        resource,
        ["rclash-cpui"],
        embed_resource::ParamsMacrosAndIncludeDirs(defines, [icons]),
    )
    .manifest_required()
    .expect("failed to embed Rclash Windows resources");
}
