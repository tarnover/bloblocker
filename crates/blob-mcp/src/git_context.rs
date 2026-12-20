//! Read checkout metadata in the MCP process, never in the shared daemon.
use serde_json::{Map, Value, json};
use std::{path::Path, process::Stdio, time::Duration};

async fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let mut command = tokio::process::Command::new("git");
    command.current_dir(cwd).args(args).kill_on_drop(true);
    // An inherited GIT_DIR/GIT_WORK_TREE (for example from a hook) must not
    // redirect discovery to a different session's checkout.
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    let output = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

// Repository identity must never copy URL credentials, query tokens or fragments.
fn remote_identity(remote: &str) -> Option<String> {
    let remote = remote.split(['?', '#']).next()?;
    if remote.chars().any(char::is_control) || remote.contains("::") {
        return None;
    }
    if let Some((scheme, rest)) = remote.split_once("://") {
        if !["https", "http", "ssh", "git", "file"].contains(&scheme) {
            return None;
        }
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority.rsplit('@').next()?;
        Some(format!("{scheme}://{host}/{path}"))
    } else if let Some((authority, path)) = remote.split_once(':') {
        // SCP-style SSH URLs: git@example.org:team/repo.git.
        if authority.contains('/') {
            return None;
        }
        Some(format!("{}:{path}", authority.rsplit('@').next()?))
    } else {
        (!remote.is_empty()).then(|| remote.to_owned())
    }
}

async fn discover(cwd: &Path) -> Option<Map<String, Value>> {
    let paths = git(
        cwd,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ],
    )
    .await?;
    let mut paths = paths.lines();
    let worktree = paths.next()?;
    #[cfg(windows)]
    let worktree = std::fs::canonicalize(worktree).ok()?;
    let common = paths.next()?;
    let (branch, commit, remote) = tokio::join!(
        git(cwd, &["symbolic-ref", "--quiet", "--short", "HEAD"]),
        git(cwd, &["rev-parse", "--verify", "HEAD"]),
        git(cwd, &["config", "--get", "remote.origin.url"]),
    );
    // The common Git directory identifies all linked worktrees even without a remote.
    let repo = remote
        .as_deref()
        .and_then(remote_identity)
        .unwrap_or_else(|| common.to_owned());
    let mut fields = Map::new();
    fields.insert("repo".into(), json!(repo));
    fields.insert("worktree".into(), json!(worktree));
    if let Some(branch) = branch {
        fields.insert("branch".into(), json!(branch));
    } else if commit.is_some() {
        fields.insert("branch".into(), json!("HEAD"));
    }
    if let Some(commit) = commit {
        fields.insert("commit".into(), json!(commit));
    }
    Some(fields)
}

pub async fn refresh(context: &mut Map<String, Value>, cwd: &Path) {
    // Do not carry stale Git fields forward from a resumed checkpoint.
    for field in ["repo", "branch", "commit", "worktree"] {
        context.remove(field);
    }
    context.insert("cwd".into(), json!(cwd));
    // No network, worktree scan, or hooks; an unavailable Git never blocks a save.
    if let Ok(Some(fields)) = tokio::time::timeout(Duration::from_secs(2), discover(cwd)).await {
        context.extend(fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(cwd: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(cwd)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    #[test]
    fn strips_remote_credentials() {
        for (input, expected) in [
            (
                "https://user:secret@example.org/team/app.git?token=secret#secret",
                "https://example.org/team/app.git",
            ),
            (
                "ssh://user:secret@example.org:2222/app.git",
                "ssh://example.org:2222/app.git",
            ),
            ("git@example.org:team/app.git", "example.org:team/app.git"),
            ("/tmp/local.git", "/tmp/local.git"),
        ] {
            assert_eq!(remote_identity(input).as_deref(), Some(expected));
        }
        assert!(remote_identity("ext::secret command").is_none());
        assert!(remote_identity("https://host/repo\nsecret").is_none());
    }
    #[tokio::test]
    async fn linked_worktrees_refresh_head_and_preserve_custom_context() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let linked = root.path().join("linked");
        std::fs::create_dir(&repo).unwrap();
        run(&repo, &["init", "-b", "main"]);
        run(&repo, &["commit", "--allow-empty", "-m", "Initial"]);
        run(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feature/auth",
                linked.to_str().unwrap(),
            ],
        );
        let first = discover(&repo).await.unwrap();
        let mut context = first.clone();
        context.insert("session".into(), json!("worker-auth"));
        run(&linked, &["commit", "--allow-empty", "-m", "Feature"]);
        refresh(&mut context, &linked).await;
        assert_eq!(context["repo"], first["repo"]);
        assert_eq!(context["branch"], "feature/auth");
        assert_ne!(context["commit"], first["commit"]);
        assert_eq!(context["commit"], run(&linked, &["rev-parse", "HEAD"]));
        assert_eq!(context["session"], "worker-auth");
        assert_eq!(
            context["worktree"],
            json!(std::fs::canonicalize(&linked).unwrap())
        );
        run(&linked, &["checkout", "--detach"]);
        refresh(&mut context, &linked).await;
        assert_eq!(context["branch"], "HEAD");
        run(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "https://user:secret@example.org/app.git?token=secret",
            ],
        );
        refresh(&mut context, &linked).await;
        assert_eq!(context["repo"], "https://example.org/app.git");
    }
    #[tokio::test]
    async fn unborn_and_non_repository_do_not_keep_stale_fields() {
        let root = tempfile::tempdir().unwrap();
        let mut context = Map::from_iter([("commit".into(), json!("stale"))]);
        refresh(&mut context, root.path()).await;
        assert_eq!(context.len(), 1);
        assert!(context.contains_key("cwd"));
        run(root.path(), &["init", "-b", "main"]);
        refresh(&mut context, root.path()).await;
        assert_eq!(context["branch"], "main");
        assert!(!context.contains_key("commit"));
    }
}
