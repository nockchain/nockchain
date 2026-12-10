#[path = "../git_revision.rs"]
mod git_revision;

fn main() {
    git_revision::emit();
}
