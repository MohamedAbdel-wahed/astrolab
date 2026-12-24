//! Who may open the dashboard: everyone where `APP_ENV` is `local`; elsewhere whoever the
//! application's policy lets in, which until it names one is nobody.
use std::{future::Future, marker::PhantomData, pin::Pin, sync::Arc};

use laravel::{
    auth::{Ability, Authenticatable},
    http::{Middleware, Next, Request, Response},
};

type Answer<'a> = Pin<Box<dyn Future<Output = laravel::Result<bool>> + Send + 'a>>;

/// A policy method with its user type forgotten.
pub(crate) trait Gate: Send + Sync {
    fn allows<'a>(&'a self, request: &'a Request) -> Answer<'a>;
}

struct Policy<U, A, M> {
    ability: A,
    // Only names the types; holds none of them.
    types: PhantomData<fn() -> (U, M)>,
}

impl<U: Authenticatable, M: 'static, A: Ability<U, (), M> + 'static> Gate for Policy<U, A, M> {
    fn allows<'a>(&'a self, request: &'a Request) -> Answer<'a> {
        Box::pin(request.can(self.ability, ()))
    }
}

pub(crate) fn gate<U: Authenticatable, M: 'static>(
    ability: impl Ability<U, (), M> + 'static,
) -> Arc<dyn Gate> {
    Arc::new(Policy {
        ability,
        types: PhantomData,
    })
}

pub(crate) struct Access(Option<Arc<dyn Gate>>);

impl Access {
    pub(crate) fn new(gate: Option<Arc<dyn Gate>>) -> Self {
        Self(gate)
    }
}

impl Middleware for Access {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if !laravel::config().app.env.is_local() {
            let allowed = match &self.0 {
                Some(gate) => gate.allows(&request).await?,
                None => false,
            };
            if !allowed {
                laravel::abort!(403);
            }
        }
        Ok(next.run(request).await)
    }
}
