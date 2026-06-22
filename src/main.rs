use std::env;

use anyhow::anyhow;
use chrono::{Days, Utc};
use serde::Deserialize;

#[derive(Deserialize)]
struct SearchResponse {
    items: Vec<CommitItem>,
}

#[derive(Deserialize)]
struct CommitItem {
    sha: String,
    commit: CommitInfo,
    repository: RepoInfo,
}

#[derive(Deserialize)]
struct CommitInfo {
    message: String,
    committer: CommitterInfo,
}

#[derive(Deserialize)]
struct CommitterInfo {
    date: String,
}

#[derive(Deserialize)]
struct RepoInfo {
    full_name: String,
}

#[derive(Deserialize, Default)]
struct CommitStats {
    additions: i64,
    deletions: i64,
}

fn main() -> anyhow::Result<()> {
    let mut args = env::args();
    let program = args.next().ok_or_else(|| anyhow!("Missing program name"))?;
    let username = args
        .next()
        .ok_or_else(|| anyhow!("Usage: {program} <github-username> [output.csv]"))?;
    let output = args.next();
    let output = output.as_deref().unwrap_or("contributions.csv");
    let token = env::var("GITHUB_TOKEN")?;

    let now = Utc::now();
    let back = Days::new(90);
    let from = now
        .checked_sub_days(back)
        .ok_or_else(|| anyhow!("Cannot subtract {back:?} from {now}"))?
        .format("%Y-%m-%d")
        .to_string();

    let to = now
        .checked_add_days(Days::new(2))
        .ok_or_else(|| anyhow!("Cannot add 2 to {now}"))?
        .format("%Y-%m-%d")
        .to_string();

    let client = reqwest::blocking::Client::builder()
        .user_agent("gh-contribs/0.1")
        .build()?;

    let mut all_items = Vec::new();
    let per_page = 100;

    for page in 1.. {
        let url = format!(
            "https://api.github.com/search/commits?q=author:{username}+committer-date:{from}..{to}&sort=committer-date&order=desc&per_page={per_page}&page={page}",
        );

        let resp = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .header("Accept", "application/vnd.github+json")
            .send()?
            .error_for_status()?;

        let text = resp.text()?;
        let body: SearchResponse = serde_json::from_str(&text)
            .map_err(|e| anyhow!("failed to parse response: {e}, response: {text:.500}"))?;

        let count = body.items.len();
        all_items.extend(body.items);

        if count < per_page {
            break;
        }
    }

    let mut writer = csv::Writer::from_path(output)?;
    writer.write_record(["date", "repo", "sha", "additions", "deletions", "message"])?;

    for item in &all_items {
        let sha = &item.sha;
        let repo = &item.repository.full_name;
        let msg = item.commit.message.replace(['\n', '\r'], " ");

        let stats_url = format!("https://api.github.com/repos/{repo}/commits/{sha}");
        let stats_resp = client
            .get(&stats_url)
            .header("Authorization", format!("Bearer {}", token))
            .header("Accept", "application/vnd.github+json")
            .send()?
            .error_for_status()?;
        let full: serde_json::Value = stats_resp.json()?;
        let stats =
            serde_json::from_value::<CommitStats>(full.get("stats").cloned().unwrap_or_default())
                .unwrap_or_default();

        writer.write_record([
            &item.commit.committer.date,
            repo,
            sha,
            &stats.additions.to_string(),
            &stats.deletions.to_string(),
            &msg,
        ])?;
    }

    writer.flush()?;

    println!(
        "Wrote {} commits for '{username}' to {output}",
        all_items.len(),
    );
    Ok(())
}
