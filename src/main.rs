use std::env;

use anyhow::{anyhow, Context};
use chrono::{DateTime, Days, Utc};
use clap::{CommandFactory, Parser};
use futures::{StreamExt, TryStreamExt};
use serde::Deserialize;

#[derive(Parser)]
#[command(about = "Fetch GitHub commits for a user as CSV", disable_help_flag = true)]
struct Args {
    #[arg(long = "help", help = "Print help")]
    help: bool,
    username: String,
    #[arg(short, long, default_value = "contributions.csv")]
    output: String,
    #[arg(
        short,
        long,
        help = "Fetch line additions/deletions (slower — one API call per commit)"
    )]
    stats: bool,
    #[arg(long, help = "Start date (YYYY-MM-DD, default: 90 days ago)")]
    since: Option<String>,
    #[arg(long, help = "End date (YYYY-MM-DD, default: today + 2 days)")]
    to: Option<String>,
    #[arg(short = 'h', long = "human", help = "Format dates in human-friendly format with timezone offset")]
    human: bool,
}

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

#[derive(Deserialize, Default, Clone)]
struct CommitStats {
    additions: i64,
    deletions: i64,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let script_start = std::time::Instant::now();
    let args = match Args::try_parse() {
        Ok(a) if a.help => {
            let mut cmd = Args::command();
            cmd.print_help()?;
            println!();
            return Ok(());
        }
        Ok(a) => a,
        Err(e) => return Err(e.into())
    };
    let token = env::var("GITHUB_TOKEN")?;
    let now = Utc::now();
    let from = args
        .since
        .or_else(|| {
            let earlier = now.checked_sub_days(Days::new(90))?;
            Some(earlier.format("%Y-%m-%d").to_string())
        })
        .ok_or_else(|| anyhow!("Cannot subtract 90 days from {now}"))?;
    let to = args
        .to
        .or_else(|| {
            let later = now.checked_add_days(Days::new(2))?;
            Some(later.format("%Y-%m-%d").to_string())
        })
        .ok_or_else(|| anyhow!("Cannot add 2 days to {now}"))?;
    let client = reqwest::Client::builder()
        .user_agent("gh-contribs/0.1")
        .build()?;

    let mut all_items = Vec::new();
    let per_page = 100;

    for page in 1.. {
        let url = format!(
            "https://api.github.com/search/commits?q=author:{username}+committer-date:{from}..{to}&sort=committer-date&order=desc&per_page={per_page}&page={page}",
            username = args.username,
        );

        let resp = client
            .get(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/vnd.github+json")
            .send()
            .await?
            .error_for_status()?;

        let text = resp.text().await?;
        let body: SearchResponse = serde_json::from_str(&text)
            .map_err(|e| anyhow!("failed to parse response: {e}, response: {text:.500}"))?;

        let count = body.items.len();
        all_items.extend(body.items);

        if count < per_page {
            break;
        }
    }

    // Fetch per-commit stats concurrently (max 10 in-flight).
    let stats_map: Vec<CommitStats> = if args.stats {
        let fetches = all_items.iter().map(|item| {
            let url = format!(
                "https://api.github.com/repos/{}/commits/{}",
                item.repository.full_name, item.sha,
            );
            let request = client
                .get(&url)
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/vnd.github+json");
            async move {
                let resp = request.send().await?.error_for_status()?;
                let full: serde_json::Value = resp.json().await?;
                let stats =
                    serde_json::from_value(full.get("stats").cloned().context("Missing stats")?)
                        .map_err(anyhow::Error::from)?;
                Ok::<_, anyhow::Error>(stats)
            }
        });

        // with 10, it produced 403 unautorized response
        futures::stream::iter(fetches)
            .buffered(8)
            .try_collect::<Vec<_>>()
            .await?
    } else {
        Vec::new()
    };

    let date_fmt = if args.human {
        if let Some(item) = all_items.first() {
            if let Ok(dt) = DateTime::parse_from_rfc3339(&item.commit.committer.date) {
                let offset = dt.offset().local_minus_utc();
                if offset < 0 {
                    "%m/%d/%Y %H:%M"
                } else if offset / 3600 <= 3 {
                    "%d.%m.%Y %H:%M"
                } else {
                    "%Y-%m-%d %H:%M"
                }
            } else {
                "%Y-%m-%d %H:%M"
            }
        } else {
            "%Y-%m-%d %H:%M"
        }
    } else {
        ""
    };

    let mut output_buf: Vec<u8> = Vec::new();
    {
        let mut writer = csv::Writer::from_writer(std::io::Cursor::new(&mut output_buf));
        let date_header = if args.human {
            if let Some(item) = all_items.first() {
                if let Ok(dt) = DateTime::parse_from_rfc3339(&item.commit.committer.date) {
                    let offset = dt.offset().local_minus_utc();
                    let hours = offset / 3600;
                    let mins = (offset.abs() / 60) % 60;
                    let suffix = if mins == 0 {
                        if hours >= 0 { format!("UTC+{hours}") } else { format!("UTC{hours}") }
                    } else {
                        let sign = if hours >= 0 { '+' } else { '-' };
                        format!("UTC{sign}{}:{:02}", hours.abs(), mins)
                    };
                    format!("time ({suffix})")
                } else {
                    "time".to_string()
                }
            } else {
                "time".to_string()
            }
        } else {
            "date".to_string()
        };
        writer.write_record([&date_header, "additions", "deletions", "repo", "sha", "message"])?;

        for (i, item) in all_items.iter().enumerate() {
            let sha = &item.sha;
            let repo = &item.repository.full_name;
            let msg = item.commit.message.replace(['\n', '\r'], " ");
            let stats = &stats_map[i];
            let date = if args.human {
                DateTime::parse_from_rfc3339(&item.commit.committer.date)
                    .map(|dt| dt.format(date_fmt).to_string())
                    .unwrap_or_else(|_| item.commit.committer.date.clone())
            } else {
                item.commit.committer.date.clone()
            };

            writer.write_record([
                &date,
                &stats.additions.to_string(),
                &stats.deletions.to_string(),
                repo,
                sha,
                &msg,
            ])?;
        }

        writer.flush()?;
    }
    tokio::fs::write(&args.output, &output_buf).await?;

    println!(
        "Wrote {} commits for '{}' to {} in {:?}",
        all_items.len(),
        args.username,
        args.output,
        script_start.elapsed()
    );
    Ok(())
}
