#[path = "../git_revision.rs"]
mod git_revision;

fn main() {
    let bazel_vars = [
        "BUILD_EMBED_LABEL", "BUILD_HOST", "BUILD_USER", "BUILD_TIMESTAMP", "FORMATTED_DATE",
    ];

    for var in bazel_vars {
        println!("cargo:rerun-if-env-changed={var}");
        let value = std::env::var(var);
        println!(
            "cargo:rustc-env={var}={}",
            value.as_deref().unwrap_or("unknown")
        );
    }

    git_revision::emit();
}
