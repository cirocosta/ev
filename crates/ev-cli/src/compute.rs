//! `ev compute`: the pools a server can run pods in.
use std::io::Write as _;

use ev_client::ComputePool;

use crate::app::{App, no_words};
use crate::{Result, args::Args, selection::single_line};

/// The table's width, so it fits a common terminal.
const WIDTH: usize = 100;

impl App {
    pub fn compute(input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["remote"], &["refresh", "json"])?;
        let app = Self::find()?;
        no_words(&args)?;
        let client = app.connect(args.get("remote"))?;
        let pools = client.compute(args.flag("refresh"))?;
        if args.flag("json") {
            writeln!(
                std::io::stdout(),
                "{}",
                serde_json::to_string_pretty(&pools)?
            )?;
        } else {
            write!(std::io::stdout(), "{}", table(&pools))?;
        }
        Ok(())
    }
}

/// One line per pool, in columns that fit [`WIDTH`]; a long field ends
/// in `...`, and `--json` has it whole. `OPEN` counts open sessions.
/// Labels leave out ev's own, which the other columns show.
fn table(pools: &[ComputePool]) -> String {
    let rows: Vec<[String; 6]> = pools
        .iter()
        .map(|pool| {
            let mut labels: Vec<String> = pool
                .labels
                .iter()
                .filter(|(key, _)| !matches!(key.as_str(), "provider" | "pool" | "os"))
                .map(|(key, value)| format!("{key}={value}"))
                .collect();
            if pool.explicit {
                labels.insert(0, "explicit".into());
            }
            [
                pool.name.clone(),
                if pool.provider.is_empty() {
                    "-".into()
                } else {
                    pool.provider.clone()
                },
                pool.context.clone(),
                pool.sessions.to_string(),
                if labels.is_empty() {
                    "-".into()
                } else {
                    labels.join(",")
                },
                pool.status.clone(),
            ]
            .map(|field| single_line(&field))
        })
        .collect();
    let header = ["NAME", "PROVIDER", "CONTEXT", "OPEN", "LABELS", "STATUS"];
    // the status takes what the others leave, at least 24 columns.
    let caps = [16, 10, 18, 4, 18];
    let mut widths = [0; 6];
    for (column, cap) in caps.iter().enumerate() {
        widths[column] = rows
            .iter()
            .map(|row| row[column].chars().count())
            .chain([header[column].len()])
            .max()
            .unwrap_or(0)
            .min(*cap);
    }
    widths[5] = WIDTH - widths[..5].iter().map(|width| width + 2).sum::<usize>();
    let mut out = String::new();
    for row in std::iter::once(header.map(String::from)).chain(rows) {
        let cells: Vec<String> = row
            .iter()
            .zip(widths)
            .map(|(cell, width)| format!("{:width$}", fit(cell, width)))
            .collect();
        out.push_str(cells.join("  ").trim_end());
        out.push('\n');
    }
    out
}

/// `text` cut to `width` characters, ending in `...` when cut.
fn fit(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let kept: String = text.chars().take(width.saturating_sub(3)).collect();
    format!("{kept}...")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn the_table_fits_a_hundred_columns_and_leaves_out_evs_labels() {
        let pools = vec![
            ComputePool {
                name: "gpu".into(),
                provider: "kubernetes".into(),
                context: "kind-ev".into(),
                labels: BTreeMap::from([
                    ("accelerator".into(), "l4".into()),
                    ("os".into(), "linux".into()),
                    ("pool".into(), "gpu".into()),
                    ("provider".into(), "kubernetes".into()),
                ]),
                explicit: true,
                idle: "5m".into(),
                status: "ok".into(),
                sessions: 2,
            },
            ComputePool {
                name: "a-pool-with-a-rather-long-name".into(),
                context: "arn:aws:eks:eu-west-1:123456789012:cluster/agents".into(),
                status: "settings compute.a-pool-with-a-rather-long-name.provider must be kubernetes, docker, or ssh\nnext".into(),
                ..ComputePool::default()
            },
        ];
        let table = table(&pools);
        let expected = [
            "NAME              PROVIDER    CONTEXT             OPEN  LABELS              STATUS",
            "gpu               kubernetes  kind-ev             2     explicit,accele...  ok",
            "a-pool-with-a...  -           arn:aws:eks:eu-...  0     -                   settings compute.a-po...",
        ];
        assert_eq!(table.lines().collect::<Vec<_>>(), expected);
        assert!(
            table.lines().all(|line| line.chars().count() <= WIDTH),
            "{table}"
        );
    }
}
