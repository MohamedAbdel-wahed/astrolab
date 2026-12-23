//! `cached()` must not be silently ignored while nothing caches in-process.

mod common;

use astrolab_laravel::{Astrolab, Error};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;

#[laravel::test(app = common::create)]
async fn a_cached_query_is_refused_until_caching_exists(app: Application) {
    let query = Astrolab::events()
        .count()
        .last_days(1)
        .cached(600.seconds());

    // The engine and the fake agree, so a test cannot pass where production fails.
    let real = query.get().await.unwrap_err();
    assert_eq!(real, Error::CacheUnsupported);
    assert_eq!(real.code(), "cache_unsupported");

    let fake = app.swap(Astrolab::fake());
    assert_eq!(query.get().await.unwrap_err(), Error::CacheUnsupported);
    fake.assert_nothing_queried();
}
