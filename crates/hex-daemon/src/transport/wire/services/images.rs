//! A durable claim prevents retries (including after a crash) from charging twice.
use super::*;
use crate::assets::{AvatarPrompt, GENERATION_PATH, ImageGenTransport};
use hex_agent::live::ImageGenBinding;
use hex_core::SecretRedactor;
use settings::avatars;
use turns::spend::{self, Cost};

#[derive(serde::Serialize, serde::Deserialize)]
struct ImageCommand {
    id: CommandId,
    digest: [u8; 32],
    result: Option<A>,
}
record!(ImageCommand, CommandId, id);

impl ImageCommand {
    fn new(id: &CommandId, c: &C) -> Result<Self> {
        let key = Uuid::parse_str(id.as_str()).map_err(|_| Error::Invalid)?;
        valid(key.get_version_num() == 7 && key.to_string() == id.as_str())?;
        Ok(Self {
            id: id.clone(),
            digest: receipts::digest(c)?,
            result: None,
        })
    }

    fn previous(&self, db: &Connection) -> Result<Option<A>> {
        let Some(old) = Self::find(db, &self.id)? else {
            return Ok(None);
        };
        require(self.digest == old.digest)?;
        old.result.ok_or(Error::OutcomeUnknown).map(Some)
    }

    fn complete(mut self, db: &Connection, result: A) -> Result<A> {
        self.result = Some(result.clone());
        self.save(db)?;
        Ok(result)
    }
}

pub(in crate::transport::wire) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    if !k.providers.dynamic() {
        return Err(Error::Denied);
    }
    match &c {
        C::SetImageGenerationRoute { command_id, route } => {
            let request = ImageCommand::new(command_id, &c)?;
            let route = route.clone();
            write(k, move |db| {
                if let Some(result) = request.previous(db)? {
                    return Ok(result);
                }
                let mut settings = settings::load(db)?;
                if settings.image_generation_route != route {
                    set_route(db, &settings.image_generation_route, &route)?;
                    settings.image_generation_route = route.clone();
                    settings::save(db, &settings)?;
                }
                request.complete(db, A::ImageGenerationRouteUpdated { route })
            })
        }
        C::GenerateAvatar {
            command_id,
            target,
            prompt,
        } => {
            // Only the trusted subject can leave this machine. Never forward free-form text.
            if let Some(prompt) = prompt {
                clean(prompt)?;
            }
            generate(k, s, ImageCommand::new(command_id, &c)?, target.clone())
        }
        _ => Err(Error::Invalid),
    }
}

fn service(db: &Connection, route: &ModelRoute) -> Result<ServiceView> {
    let view = get(db, &route.service_id)?;
    if !view.enabled
        || !matches!(
            view.protocol,
            Protocol::OpenAiChat | Protocol::OpenAiResponses
        )
        || !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM service_models WHERE service=? AND model=?)",
            params![route.service_id.as_str(), route.model_id],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(Error::Rpc(ErrorCode::BackendUnavailable));
    }
    Ok(view)
}

fn set_route(db: &Connection, old: &Option<ModelRoute>, new: &Option<ModelRoute>) -> Result<()> {
    if let Some(route) = new {
        service(db, route)?;
    }
    let next = new.as_ref().map(|r| &r.service_id);
    for id in old
        .as_ref()
        .map(|r| &r.service_id)
        .filter(|id| Some(*id) != next)
        .into_iter()
        .chain(next)
    {
        let mut v = revision(db, id, get(db, id)?.rev)?;
        v.is_image_generation = Some(id) == next;
        publish(db, &v, ServiceChangeKind::ImageGenerationChanged)?;
    }
    Ok(())
}

#[derive(Clone, PartialEq)]
struct Plan {
    route: ModelRoute,
    view: ServiceView,
    key: Option<Uuid>,
    subject: avatars::Subject,
}
impl Plan {
    fn load(db: &Connection, target: &AvatarTarget) -> Result<Self> {
        let route = settings::load(db)?
            .image_generation_route
            .ok_or(Error::Rpc(ErrorCode::BackendUnavailable))?;
        let view = service(db, &route)?;
        let key = key(db, &view.id)?;
        if !view.is_image_generation
            || view.key_state == ServiceKeyState::Missing
            || (view.key_state == ServiceKeyState::LocalNoKey) != key.is_none()
            || provider_loopback::is_loopback(&view.endpoint_display) != key.is_none()
        {
            return Err(Error::Denied);
        }
        Ok(Self {
            route,
            view,
            key,
            subject: avatars::subject(db, target)?,
        })
    }

    fn bind(&self, k: &Kernel, s: &Session, guard: &mut SecretRedactor) -> Result<ImageGenBinding> {
        let prefix = self
            .view
            .endpoint_display
            .strip_suffix(match self.view.protocol {
                Protocol::OpenAiChat => "/chat/completions",
                Protocol::OpenAiResponses => "/responses",
                _ => return Err(Error::Denied),
            })
            .ok_or(Error::Denied)?;
        let endpoint = format!("{prefix}{GENERATION_PATH}");
        if let Some(key) = self.key {
            let raw = k
                .vault
                .read_at(&crate::platform::Host::new(&k.gate, s), key)?;
            let secret = std::str::from_utf8(&raw).map_err(|_| Error::Denied)?;
            guard.register_canary(secret);
            ImageGenBinding::https(&endpoint, secret.into())
        } else {
            ImageGenBinding::local_no_key(&endpoint)
        }
        .map_err(|_| Error::Denied)
    }
}

struct Transport<'a> {
    kernel: &'a Kernel,
    session: &'a Session,
    target: &'a AvatarTarget,
    plan: &'a Plan,
    attempted: std::cell::Cell<bool>,
}
impl ImageGenTransport for Transport<'_> {
    fn generate(
        &self,
        route: &ModelRoute,
        prompt: &str,
        cancel: &TurnCancel,
        _guard: &SecretRedactor,
    ) -> Result<Vec<u8>> {
        require(*route == self.plan.route)?;
        let mut guard = SecretRedactor::new();
        let binding = self.plan.bind(self.kernel, self.session, &mut guard)?;
        let target = self.target.clone();
        let expected = self.plan.clone();
        self.kernel
            .store
            .db
            .call(move |db| require(Plan::load(db, &target)? == expected))?;
        if self.attempted.replace(true) {
            return Err(Error::Denied);
        }
        binding
            .generate_blocking(&route.model_id, prompt, cancel, &guard)
            .map_err(|_| Error::Rpc(ErrorCode::BackendUnavailable))
    }
}

fn generate(k: &Kernel, s: &Session, request: ImageCommand, target: AvatarTarget) -> Result<A> {
    let _publication = avatars::publication(k)?;
    let wanted = target.clone();
    let providers = k.providers.clone();
    let start = k.store.db.write(move |db| {
        if let Some(result) = request.previous(db)? {
            return Ok(Err(result));
        }
        let plan = Plan::load(db, &wanted)?;
        let at = now()?.get();
        let cost = if plan.key.is_none() {
            hex_agent::live::HttpBinding::local_no_key(
                api(plan.view.protocol)?,
                &plan.view.endpoint_display,
            )
            .map_err(|_| Error::Denied)?;
            Cost::Local
        } else {
            Cost::Metered(
                providers
                    .evidence()
                    .and_then(|e| e.image_price(&plan.view, &plan.route.model_id, plan.key, at)),
            )
        };
        let charge = fresh();
        let warning = spend::reserve(db, &charge, cost)?;
        request.save(db)?;
        Ok(Ok((request, plan, charge, at, warning)))
    })?;
    let (request, plan, charge, at, warning) = match start {
        Ok(pair) => pair,
        Err(result) => return Ok(result),
    };
    if warning {
        k.changes.notify();
    }
    let settings = AppSettings {
        image_generation_route: Some(plan.route.clone()),
        ..Default::default()
    };
    let transport = Transport {
        kernel: k,
        session: s,
        target: &target,
        plan: &plan,
        attempted: Default::default(),
    };
    let avatar = k.assets.generate_avatar(
        &settings,
        AvatarPrompt {
            name: &plan.subject.name,
            duty: &plan.subject.duty,
        },
        &transport,
        &TurnCancel::default(),
        &SecretRedactor::new(),
        safe(at)?,
    );
    let actual = (!transport.attempted.get()).then_some(0);
    k.store
        .db
        .write(move |db| spend::settle(db, &charge, actual))?;
    k.changes.notify();
    let avatar = avatar?;
    let result = k.store.db.write(move |db| {
        require(Plan::load(db, &target)? == plan)?;
        request.complete(db, avatars::replace(db, target, Some(avatar))?)
    })?;
    k.changes.notify();
    Ok(result)
}
