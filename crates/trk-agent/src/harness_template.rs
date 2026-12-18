//! Render harness profiles with `MiniJinja` without re-expanding inserted data.

use minijinja::{Environment, ErrorKind, UndefinedBehavior, Value};
use trk_core::error::{Code, Error, Result};

fn filter_error(error: impl std::error::Error + Send + Sync + 'static) -> minijinja::Error {
    minijinja::Error::new(
        ErrorKind::InvalidOperation,
        "cannot serialize profile value",
    )
    .with_source(error)
}

pub(crate) struct Renderer {
    env: Environment<'static>,
}

impl Renderer {
    pub(crate) fn new() -> Result<Self> {
        let mut env = Environment::new();
        env.set_undefined_behavior(UndefinedBehavior::Strict);
        env.set_syntax(
            minijinja::syntax::SyntaxConfig::builder()
                .keep_trailing_newline(true)
                .build()
                .map_err(|error| template_error(&error))?,
        );
        // Harness config is not HTML: keep compact JSON and literal Unicode/HTML characters.
        env.add_filter("tojson", |value: Value| {
            serde_json::to_string(&value).map_err(filter_error)
        });
        env.add_filter("toml", |value: Value| {
            let value = toml::Value::try_from(value).map_err(filter_error)?;
            let mut out = String::new();
            serde::Serialize::serialize(&value, toml::ser::ValueSerializer::new(&mut out))
                .map_err(filter_error)?;
            Ok::<_, minijinja::Error>(out)
        });
        Ok(Self { env })
    }

    pub(crate) fn render(&self, source: &str, context: &Value) -> Result<String> {
        self.env
            .template_from_str(source)
            .and_then(|template| template.render(context))
            .map_err(|error| template_error(&error))
    }
}

fn template_error(error: &minijinja::Error) -> Error {
    Error::new(Code::ConfigInvalid, format!("harness template: {error:#}"))
}

pub(crate) fn uses_briefing(source: &str) -> bool {
    Environment::new()
        .template_from_str(source)
        .is_ok_and(|template| template.undeclared_variables(false).contains("briefing"))
}
