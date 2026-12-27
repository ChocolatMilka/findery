//! `findery duplicates`: the code a project holds more than once.

use clap::Args;
use clap_complete::ArgValueCandidates;

use findery_core::Result;
use findery_core::api::DuplicatesRequest;

use findery_client::Client;

use super::search::filter;
use crate::args::Scope;
use crate::args::complete::values;
use crate::args::vocab::Vocabulary;
use crate::ui::duplicates_view as view;
use crate::ui::render;
use crate::ui::style::Paint;
use crate::workspace::scope::resolve;

/// `findery duplicates`.
#[derive(Args)]
pub(crate) struct DuplicatesArgs {
    #[command(flatten)]
    pub(crate) scope: Scope,
    /// Groups shown, the most alike first [default: `search.duplicate_groups`]
    #[arg(short, long, value_name = "N")]
    pub(crate) k: Option<usize>,
    /// How close in meaning, 0 to 1 [default: `search.duplicate_min`]
    #[arg(long, value_name = "COSINE")]
    pub(crate) min: Option<f32>,
    /// Share of words in common, 0 to 1 [default: `search.duplicate_min_overlap`]
    #[arg(long, value_name = "SHARE")]
    pub(crate) words: Option<f32>,
    /// Skip shorter chunks [default: `search.duplicate_min_lines`]
    #[arg(long, value_name = "N")]
    pub(crate) min_lines: Option<u32>,
    /// A named restriction from `.findery/config.toml`
    #[arg(
        long = "scope",
        value_name = "SCOPE",
        add = ArgValueCandidates::new(values::scopes)
    )]
    pub(crate) search_scope: Option<String>,
    /// Only paths matching this glob; repeatable
    #[arg(long = "path", value_name = "GLOB")]
    pub(crate) paths: Vec<String>,
    /// Only this language; repeatable [default: code]
    #[arg(long = "lang", value_name = "LANG", value_parser = Vocabulary::langs())]
    pub(crate) langs: Vec<String>,
    /// Only this kind of chunk; repeatable [default: all but tests and headers]
    #[arg(long = "kind", value_name = "KIND", value_parser = Vocabulary::kinds())]
    pub(crate) kinds: Vec<String>,
}

pub(crate) async fn run(client: &Client, args: DuplicatesArgs, json: bool) -> Result<()> {
    let project = resolve(client, &args.scope).await?;
    let response = client.duplicates(&project, &request(args)?).await?;
    for warning in &response.warnings {
        eprintln!("findery: {warning}");
    }
    if json {
        return render::json(&response);
    }
    print!("{}", view::groups(&response, Paint::for_stdout()));
    Ok(())
}

fn request(args: DuplicatesArgs) -> Result<DuplicatesRequest> {
    Ok(DuplicatesRequest {
        filter: filter(args.paths, &args.langs, &args.kinds, None)?,
        scope: args.search_scope,
        min_similarity: args.min,
        min_overlap: args.words,
        min_lines: args.min_lines,
        limit: args.k,
    })
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use findery_core::model::{ChunkKind, Lang};

    use super::*;
    use crate::args::{Cli, Command};

    fn parsed(argv: &[&str]) -> DuplicatesArgs {
        match Cli::try_parse_from(argv).expect("parse").command {
            Command::Duplicates(args) => *args,
            _ => panic!("expected duplicates"),
        }
    }

    #[test]
    fn the_flags_reach_the_request_and_silence_leaves_the_server_to_decide() {
        let bare = request(parsed(&["findery", "duplicates"])).expect("valid");
        assert!(bare.min_similarity.is_none() && bare.limit.is_none());

        let args = parsed(&[
            "findery",
            "duplicates",
            "--min",
            "0.9",
            "--words",
            "0.7",
            "-k",
            "5",
            "--path",
            "crates/**",
            "--lang",
            "rust",
            "--kind",
            "test",
        ]);
        let request = request(args).expect("valid");
        assert_eq!(request.min_similarity, Some(0.9));
        assert_eq!(request.min_overlap, Some(0.7));
        assert_eq!(request.limit, Some(5));
        assert_eq!(request.filter.paths, ["crates/**"]);
        assert_eq!(request.filter.langs, [Lang::Rust]);
        assert_eq!(request.filter.kinds, [ChunkKind::Test]);
    }

    #[test]
    fn an_unknown_language_is_refused_with_the_valid_ones() {
        let err = request(parsed(&["findery", "duplicates", "--lang", "cobol"]));
        assert!(err.expect_err("cobol").to_string().contains("markdown"));
    }
}
