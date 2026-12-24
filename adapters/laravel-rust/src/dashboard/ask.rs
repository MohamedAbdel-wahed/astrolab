//! A question to the core, and its answer drawn.
use astrolab::spec::Spec;

use super::presenter::{self, Data, Slots};
use crate::{Astrolab, Error, Query, QueryResult};

/// The core does its work on a blocking thread.
pub(crate) async fn ask(astrolab: &Astrolab, query: Query) -> Result<(Spec, QueryResult), Error> {
    let spec = query.to_spec(astrolab.config())?;
    let result = astrolab.execute(spec.clone()).await?;
    Ok((spec, result))
}

/// The answer to any query as charts and a table; `None` when there are no rows.
pub(crate) async fn present(
    astrolab: &Astrolab,
    query: Query,
    slots: Slots,
) -> Result<Option<Data>, Error> {
    let (spec, result) = ask(astrolab, query).await?;
    Ok(presenter::present(&spec, astrolab.config(), &result, slots))
}
