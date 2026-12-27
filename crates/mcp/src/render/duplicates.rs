//! Groups of copies as the model reads them: one line per copy, citable.

use findery_core::api::{DuplicateGroup, DuplicatesResponse};

use super::notes;

pub fn render(response: &DuplicatesResponse) -> String {
    let mut out = notes(&response.warnings);
    let (project, compared) = (&response.project, response.compared);
    if response.groups.is_empty() {
        out.push_str(&format!(
            "No duplicate in `{project}` among {compared} chunks compared. A lower \
             `min_similarity` or `min_lines` looks wider.\n"
        ));
        return out;
    }
    out.push_str(&format!(
        "{} of {} group(s) of copies · `{project}` · {compared} chunks compared\n",
        response.groups.len(),
        response.total
    ));
    for (at, group) in response.groups.iter().enumerate() {
        out.push_str(&one(at + 1, group));
    }
    out.push_str("\nAlike is not redundant: `read` the copies before merging them.\n");
    out
}

fn one(rank: usize, group: &DuplicateGroup) -> String {
    let mut out = format!(
        "\n[{rank}] {} copies · {:.2} alike · {:.0}% of words shared\n",
        group.copies.len(),
        group.similarity,
        group.overlap * 100.0
    );
    for copy in &group.copies {
        let symbol = copy.symbol.as_deref().unwrap_or_default();
        let what = format!("{} {symbol}", copy.kind.as_str());
        out.push_str(&format!("- {} · {}\n", copy.locator(), what.trim_end()));
    }
    out
}

#[cfg(test)]
mod tests {
    use findery_core::api::DuplicateCopy;
    use findery_core::ids::ProjectId;
    use findery_core::model::{ChunkKind, Lang};

    use super::*;

    #[test]
    fn each_copy_is_one_citable_line_and_an_empty_answer_says_how_to_widen() {
        let copy = |path: &str| DuplicateCopy {
            path: path.into(),
            start_line: 1,
            end_line: 9,
            lang: Lang::Rust,
            kind: ChunkKind::Function,
            symbol: Some("retry".into()),
        };
        let mut response = DuplicatesResponse {
            project: ProjectId::new("demo").expect("id"),
            groups: vec![DuplicateGroup {
                similarity: 0.9,
                overlap: 0.75,
                copies: vec![copy("a.rs"), copy("b.rs")],
            }],
            total: 3,
            compared: 40,
            warnings: vec!["2 chunk(s) have no stored vector".into()],
        };
        let text = render(&response);
        assert!(text.starts_with("note: 2 chunk(s)"), "{text}");
        assert!(text.contains("1 of 3 group(s)"), "{text}");
        assert!(text.contains("- b.rs:L1-L9 · function retry\n"), "{text}");

        response.groups.clear();
        assert!(render(&response).contains("min_similarity"));
    }
}
