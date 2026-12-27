//! How groups of copies read in a terminal: how alike, then where each one is.

use findery_core::api::{DuplicateGroup, DuplicatesResponse};

use crate::ui::style::{Col, Columns, Paint};

/// Every group, then what was compared and how many groups are not shown.
pub(crate) fn groups(response: &DuplicatesResponse, paint: Paint) -> String {
    let mut out = String::new();
    for (at, group) in response.groups.iter().enumerate() {
        out.push_str(&one(at + 1, group, paint));
    }
    out.push_str(&paint.dim(&summary(response)));
    out.push('\n');
    out
}

fn one(rank: usize, group: &DuplicateGroup, paint: Paint) -> String {
    let title = format!("{rank}. {} copies", group.copies.len());
    let alike = format!(
        "{:.2} alike, {:.0} % of words shared",
        group.similarity,
        group.overlap * 100.0
    );
    let rows: Vec<Vec<String>> = group
        .copies
        .iter()
        .map(|copy| {
            let symbol = copy.symbol.as_deref().unwrap_or_default();
            vec![
                copy.locator(),
                format!("{} {symbol}", copy.kind.as_str())
                    .trim_end()
                    .to_string(),
            ]
        })
        .collect();
    let columns = Columns::fit(&rows);
    let mut out = format!("{}  {}\n", paint.bold(&title), paint.dim(&alike));
    for row in &rows {
        let line = columns.line(row, &[Col::LEFT, Col::LEFT], paint);
        out.push_str(&format!("   {line}\n"));
    }
    out.push('\n');
    out
}

fn summary(response: &DuplicatesResponse) -> String {
    let compared = response.compared;
    match (response.total, response.groups.len()) {
        (0, _) => format!("no duplicate among {compared} chunks"),
        (total, shown) if shown < total => {
            format!("{shown} of {total} groups among {compared} chunks; -k shows more")
        }
        (total, _) => format!("{total} group(s) among {compared} chunks"),
    }
}

#[cfg(test)]
mod tests {
    use findery_core::api::DuplicateCopy;
    use findery_core::ids::ProjectId;
    use findery_core::model::{ChunkKind, Lang};

    use super::*;

    fn response(groups: Vec<DuplicateGroup>, total: usize) -> DuplicatesResponse {
        DuplicatesResponse {
            project: ProjectId::new("demo").expect("id"),
            groups,
            total,
            compared: 12,
            warnings: Vec::new(),
        }
    }

    fn copy(path: &str, symbol: Option<&str>) -> DuplicateCopy {
        DuplicateCopy {
            path: path.into(),
            start_line: 3,
            end_line: 9,
            lang: Lang::Rust,
            kind: ChunkKind::Function,
            symbol: symbol.map(str::to_string),
        }
    }

    #[test]
    fn a_group_names_every_copy_and_the_summary_what_is_left_out() {
        let group = DuplicateGroup {
            similarity: 0.914,
            overlap: 0.97,
            copies: vec![copy("src/a.rs", Some("retry")), copy("src/long.rs", None)],
        };
        let text = groups(&response(vec![group], 4), Paint::plain());
        assert_eq!(
            text,
            "1. 2 copies  0.91 alike, 97 % of words shared\n   \
             src/a.rs:L3-L9     function retry\n   \
             src/long.rs:L3-L9  function\n\n\
             1 of 4 groups among 12 chunks; -k shows more\n"
        );
    }

    #[test]
    fn nothing_found_says_how_much_was_compared() {
        let text = groups(&response(Vec::new(), 0), Paint::plain());
        assert_eq!(text, "no duplicate among 12 chunks\n");
    }
}
