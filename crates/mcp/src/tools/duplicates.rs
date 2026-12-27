//! `duplicates`: the code a project holds more than once.

use findery_core::Result;
use findery_core::api::DuplicatesRequest;
use findery_core::model::{Lang, SearchFilter};

use super::{as_u32, as_usize};
use crate::Session;
use crate::args::Args;
use crate::catalogue;
use crate::render;

pub(super) async fn run(session: &Session, args: &Args<'_>) -> Result<String> {
    let request = DuplicatesRequest {
        filter: SearchFilter {
            paths: args.texts("paths")?,
            langs: args.choices("langs", Lang::parse, &catalogue::langs())?,
            ..SearchFilter::default()
        },
        scope: args.text("scope")?,
        min_similarity: args.number("min_similarity")?.map(|n| n as f32),
        min_overlap: None,
        min_lines: args.count("min_lines")?.map(as_u32),
        limit: args.count("k")?.map(as_usize),
    };
    let project = session.project(args).await?;
    let response = session.client().duplicates(&project, &request).await?;
    Ok(render::duplicates::render(&response))
}
