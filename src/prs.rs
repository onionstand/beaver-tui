//! Your newest pull requests on Azure DevOps, read with the `az` CLI.
//!
//! `az` takes a few seconds, so this runs on a background thread and sends the result back.

use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use serde_json::Value;

/// How many of your newest pull requests are loaded.
pub const PULL_REQUESTS_SHOWN: usize = 20;

#[derive(Clone, Debug)]
pub struct PullRequest {
    pub id: u64,
    pub repo: String,
    pub title: String,
    /// "active", "completed" or "abandoned".
    pub status: String,
    pub is_draft: bool,
    pub source_branch: String,
    pub target_branch: String,
    pub created: String,
    pub closed: String,
    pub approvals: usize,
    pub waiting_for_author: usize,
    pub rejections: usize,
    pub reviewers: usize,
    pub url: String,
}

/// The `az` command: Homebrew's place, else whatever `az` the PATH finds.
fn az_command() -> PathBuf {
    let homebrew = PathBuf::from("/opt/homebrew/bin/az");
    if homebrew.exists() {
        return homebrew;
    }
    PathBuf::from("az")
}

fn run_az(args: &[&str]) -> Result<String, String> {
    let output = Command::new(az_command())
        .args(args)
        .output()
        .map_err(|error| format!("Cannot run az: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if output.status.success() {
        return Ok(stdout);
    }
    if stderr.contains("AADSTS") || stderr.contains("az login") || stderr.contains("az logout") {
        return Err("Azure sign-in expired. In a terminal run: az logout && az login --tenant \
6feff241-ea3f-45be-baf7-bf752c5b8ec8 --scope 499b84ac-1321-427f-aa17-267ca6975798/.default"
            .to_string());
    }
    let first_line = stderr.lines().find(|line| !line.trim().is_empty()).unwrap_or("unknown error");
    Err(format!("az failed: {first_line}"))
}

fn branch_name(reference: &str) -> String {
    reference.trim_start_matches("refs/heads/").to_string()
}

/// "2026-12-15T14:20:01.12+00:00" -> "12-15 15:20" in local time.
fn local_time(iso: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(iso) {
        Ok(time) => time.with_timezone(&chrono::Local).format("%m-%d %H:%M").to_string(),
        Err(_) => String::new(),
    }
}

/// The PR's page in the browser. az gives only the API address
/// ("https://dev.azure.com/<org>/<project id>/_apis/..."), so the org is taken from there:
/// "https://dev.azure.com/<org>/<project>/_git/<repo>/pullrequest/<id>"
fn web_link(api_url: &str, project: &str, repo: &str, id: u64) -> String {
    let Some(org_end) = api_url.find("dev.azure.com/").map(|start| start + "dev.azure.com/".len()) else {
        return String::new();
    };
    let org: String = api_url[org_end..].chars().take_while(|c| *c != '/').collect();
    if org.is_empty() || project.is_empty() || repo.is_empty() {
        return String::new();
    }
    let project = project.replace(' ', "%20");
    format!("https://dev.azure.com/{org}/{project}/_git/{repo}/pullrequest/{id}")
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

pub fn parse_pull_requests(json: &str) -> Result<Vec<PullRequest>, String> {
    let list: Value = serde_json::from_str(json).map_err(|_| "az gave an answer I cannot read.".to_string())?;
    let Some(items) = list.as_array() else {
        return Err("az gave an answer I cannot read.".to_string());
    };
    let mut pull_requests = Vec::new();
    for item in items {
        let id = item.get("pullRequestId").and_then(Value::as_u64).unwrap_or(0);
        let repository = item.get("repository").cloned().unwrap_or(Value::Null);
        let repo = text(&repository, "name");
        let project = repository.get("project").cloned().unwrap_or(Value::Null);
        let url = web_link(&text(item, "url"), &text(&project, "name"), &repo, id);

        // Votes: 10 approved, 5 approved with suggestions, 0 none,
        // -5 waiting for the author, -10 rejected.
        let mut approvals = 0;
        let mut waiting_for_author = 0;
        let mut rejections = 0;
        let mut reviewers = 0;
        if let Some(list) = item.get("reviewers").and_then(Value::as_array) {
            for reviewer in list {
                reviewers += 1;
                let vote = reviewer.get("vote").and_then(Value::as_i64).unwrap_or(0);
                if vote >= 5 {
                    approvals += 1;
                } else if vote == -5 {
                    waiting_for_author += 1;
                } else if vote <= -10 {
                    rejections += 1;
                }
            }
        }

        pull_requests.push(PullRequest {
            id,
            repo,
            title: text(item, "title"),
            status: text(item, "status"),
            is_draft: item.get("isDraft").and_then(Value::as_bool).unwrap_or(false),
            source_branch: branch_name(&text(item, "sourceRefName")),
            target_branch: branch_name(&text(item, "targetRefName")),
            created: local_time(&text(item, "creationDate")),
            closed: local_time(&text(item, "closedDate")),
            approvals,
            waiting_for_author,
            rejections,
            reviewers,
            url,
        });
    }
    Ok(pull_requests)
}

fn load_pull_requests() -> Result<Vec<PullRequest>, String> {
    let me = run_az(&["account", "show", "--query", "user.name", "-o", "tsv"])?;
    let me = me.trim().to_string();
    if me.is_empty() {
        return Err("az does not know who you are. Run az login.".to_string());
    }
    let top = PULL_REQUESTS_SHOWN.to_string();
    let json = run_az(&[
        "repos", "pr", "list", "--creator", &me, "--status", "all", "--top", &top, "-o", "json",
    ])?;
    parse_pull_requests(&json)
}

/// Starts loading on a background thread; the receiver gets the result once.
pub fn start_loading() -> Receiver<Result<Vec<PullRequest>, String>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let result = load_pull_requests();
        // The app may have quit meanwhile; then nobody listens, which is fine.
        let _ = sender.send(result);
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_pull_request() {
        let json = r#"[{
            "pullRequestId": 101,
            "title": "OP-1234 Example change",
            "status": "active",
            "isDraft": false,
            "sourceRefName": "refs/heads/feature/OP-1234",
            "targetRefName": "refs/heads/test",
            "creationDate": "2026-12-15T14:20:01.12+00:00",
            "url": "https://dev.azure.com/org/0000-project-id/_apis/git/repositories/1111/pullRequests/101",
            "repository": {"name": "example-service", "project": {"name": "project"}},
            "reviewers": [{"vote": 10}, {"vote": 5}, {"vote": -5}, {"vote": 0}]
        }]"#;
        let pull_requests = parse_pull_requests(json).expect("parses");
        let pull_request = &pull_requests[0];
        assert_eq!(pull_request.id, 101);
        assert_eq!(pull_request.repo, "example-service");
        assert_eq!(pull_request.source_branch, "feature/OP-1234");
        assert_eq!(pull_request.target_branch, "test");
        assert_eq!(pull_request.approvals, 2);
        assert_eq!(pull_request.waiting_for_author, 1);
        assert_eq!(pull_request.reviewers, 4);
        assert_eq!(
            pull_request.url,
            "https://dev.azure.com/org/project/_git/example-service/pullrequest/101"
        );
        assert_eq!(pull_request.closed, "");
    }
}
