use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use crate::components::branch::Branch;
use crate::components::shell_tools::MOVE_CHANNEL;
use crate::components::{
    browser_tools, expert_definitions, interface_permissions, interruption, skill_library,
    subagent, trust_policy,
};
use crate::contracts::event::EventTypeDecl;
use crate::{
    core_events as ce, Component, ComponentManifest, Ctx, EventDraft, EventEnvelope, LogReader,
    PortDecl,
};

use super::{
    read_grants, AuthorizationSources, CommandRule, Decision, FlowGrant, GrantMatcher, GrantState,
    Invocation, ToolRule, AUTH_REQUESTED, CHANNEL, DECISION, NAME, STATE,
};

pub fn manifest() -> ComponentManifest {
    let mut manifest = trust_policy::manifest();
    manifest.name = NAME.into();
    manifest.entry = format!("builtin:{NAME}");
    manifest.inputs = vec![
        PortDecl::new("review", &[ce::TOOL_EXEC_STARTED]),
        PortDecl::new("answer", &[ce::EXTERNAL_INPUT]),
        PortDecl::new("control", &[ce::INTERRUPTED]),
        // Commands of experts. They are judged like those of this stream, and
        // a decision is all that comes of it here: the expert runs them. Not
        // by their types, which only an assembly with experts has.
        PortDecl::new("experts", &["*"]),
    ];
    manifest.outputs = vec![
        PortDecl::new("forward", &[ce::TOOL_EXEC_STARTED]),
        PortDecl::new("verdict", &[ce::TOOL_EXEC_COMPLETED]),
        PortDecl::new("request", &[AUTH_REQUESTED]),
        PortDecl::new("decision", &[DECISION]),
        PortDecl::new("state", &[STATE]),
        PortDecl::new("answered", &[ce::EXTERNAL_INPUT]),
        PortDecl::new("interrupted", &[ce::INTERRUPTED]),
    ];
    manifest.events = vec![
        EventTypeDecl::new(AUTH_REQUESTED, "An operation needs human authorization")
            .with_schema(json!({"type":"object", "required":["request","held","tool","summary","grants"],
                "properties":{"request":{"type":"string"},"held":{"type":"string"},"tool":{"type":"string"},
                    "summary":{"type":"string"},"grants":{"type":"array"}}})),
        EventTypeDecl::decision(DECISION, "An operation authorization decision")
            .with_schema(json!({"type":"object", "required":["verdict"],
                "properties":{"verdict":{"enum":["granted","denied","cancelled"]}}})),
        EventTypeDecl::decision(STATE, "Flow-scoped operation grants changed")
            .with_schema(json!({"type":"object", "required":["grants"], "properties":{"grants":{"type":"object"}}})),
    ];
    manifest
}

struct Pending {
    request: EventEnvelope,
    proposals: Vec<GrantMatcher>,
}

/// How this call ended, if it has.
fn ending(log: &LogReader, sent: &EventEnvelope) -> std::io::Result<Option<EventEnvelope>> {
    let mut found = None;
    log.scan_back_headers(|header, _| {
        if header.seq <= sent.seq || found.is_some() {
            return Ok(Some(()));
        }
        if ce::is_outcome(&header.event_type) && header.causes.contains(&sent.id) {
            found = Some(header.id.clone());
        }
        Ok(None)
    })?;
    found.map_or(Ok(None), |id| log.get(&id))
}

/// Whether the person asked for this call to go on in the background, and had
/// not interrupted before that.
fn moved(log: &LogReader, sent: &EventEnvelope) -> std::io::Result<bool> {
    let mut said = Vec::new();
    log.scan_back_headers(|header, _| {
        if header.seq <= sent.seq {
            return Ok(Some(()));
        }
        if [ce::EXTERNAL_INPUT, ce::INTERRUPTED].contains(&header.event_type.as_str()) {
            said.push(header.id.clone());
        }
        Ok(None)
    })?;
    for id in said.iter().rev() {
        let Some(event) = log.get(id)? else { continue };
        if interruption::is_stop(&event) {
            return Ok(false);
        }
        if event.payload["channel"] == MOVE_CHANNEL && event.payload["started"] == sent.id {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether this is the command of an expert. It is called in the expert's own
/// stream, so here it must neither be forwarded to a tool nor be given the
/// outcome of a call: this stream would run it, or answer a call it never made.
fn from_expert(request: &EventEnvelope) -> bool {
    request.event_type == subagent::PERMISSION_REQUESTED
}

pub struct OperationPolicy {
    ask: bool,
    /// Only the configured rules allow a command. What a person allowed in
    /// this conversation, or for an interface, was said to somebody at a
    /// terminal: it neither counts here nor changes. Answers to the questions of
    /// other gates still pass through.
    rules_only: bool,
    shell_tools: Vec<String>,
    rules: Vec<CommandRule>,
    tool_rules: Vec<ToolRule>,
    sources: AuthorizationSources,
    controllers: Vec<String>,
    grants: GrantState,
    pending: HashMap<String, Pending>,
    answered_questions: HashSet<String>,
    restored_through: u64,
    settled: HashSet<String>,
    invalid: Option<String>,
}

impl OperationPolicy {
    pub fn from_config(config: Option<&Value>) -> Self {
        let rules = config
            .and_then(|c| c.get("rules"))
            .cloned()
            .unwrap_or_else(|| json!([]));
        let rules = serde_json::from_value::<Vec<CommandRule>>(rules);
        let invalid = rules.as_ref().err().map(ToString::to_string).or_else(|| {
            rules
                .as_ref()
                .ok()
                .filter(|rules| rules.iter().any(|rule| rule.pattern.is_empty()))
                .map(|_| "command rule patterns cannot be empty".into())
        });
        let strings = |key: &str, default: &[&str]| -> Result<Vec<String>, String> {
            let value = config
                .and_then(|c| c.get(key))
                .cloned()
                .unwrap_or_else(|| json!(default));
            let names: Vec<String> =
                serde_json::from_value(value).map_err(|e| format!("{key}: {e}"))?;
            if names.iter().any(String::is_empty) {
                return Err(format!("{key} cannot contain empty names"));
            }
            Ok(names)
        };
        let ask = config.is_some_and(|c| c["stance"] == "ask");
        let rules_only = match config.and_then(|c| c.get("rulesOnly")) {
            None => Ok(false),
            Some(Value::Bool(true)) if ask => {
                Err("rulesOnly leaves nothing to ask: it needs the stance deny".to_string())
            }
            Some(value) => value
                .as_bool()
                .ok_or_else(|| "rulesOnly must be true or false".to_string()),
        };
        let shell_tools = strings("shellTools", &["Run"]);
        let tool_rules = match config.and_then(|c| c.get("toolRules")) {
            None => Ok(Vec::new()),
            Some(rules) => serde_json::from_value::<Vec<ToolRule>>(rules.clone())
                .map_err(|error| error.to_string())
                .and_then(|rules| {
                    let shell_tools = shell_tools.as_deref().unwrap_or_default();
                    rules.iter().try_for_each(|rule| rule.check(shell_tools))?;
                    Ok(rules)
                })
                .map_err(|error| format!("toolRules: {error}")),
        };

        let controllers = strings("controllers", &["ui"]);
        let invalid = invalid
            .or_else(|| shell_tools.as_ref().err().cloned())
            .or_else(|| controllers.as_ref().err().cloned())
            .or_else(|| rules_only.as_ref().err().cloned())
            .or_else(|| tool_rules.as_ref().err().cloned());
        Self {
            ask,
            // What cannot be read is not taken for permission
            rules_only: rules_only.unwrap_or(true),
            shell_tools: shell_tools.unwrap_or_default(),
            rules: rules.unwrap_or_default(),
            tool_rules: tool_rules.unwrap_or_default(),
            sources: AuthorizationSources::from_config(config),
            controllers: controllers.unwrap_or_default(),
            grants: GrantState::default(),
            pending: HashMap::new(),
            answered_questions: HashSet::new(),
            restored_through: 0,
            settled: HashSet::new(),
            invalid,
        }
    }

    fn publish(&self, cause: Option<&EventEnvelope>, reason: &str, ctx: &mut Ctx) {
        let causes: Vec<_> = cause.into_iter().map(|e| e.id.as_str()).collect();
        ctx.emit(
            "state",
            EventDraft::new(STATE, &causes, json!(self.grants)).with_reason(reason),
        );
    }

    fn forward(
        &mut self,
        request: &EventEnvelope,
        answer: Option<&EventEnvelope>,
        reason: &str,
        evidence: Value,
        ctx: &mut Ctx,
    ) {
        let mut causes = vec![request.id.as_str()];
        if let Some(answer) = answer {
            causes.push(&answer.id);
        }
        ctx.emit(
            "decision",
            EventDraft::new(
                DECISION,
                &causes,
                json!({"held":request.id,"verdict":"granted","authorization":evidence}),
            )
            .with_reason(reason),
        );
        if !from_expert(request) {
            ctx.emit(
                "forward",
                EventDraft::new(ce::TOOL_EXEC_STARTED, &causes, request.payload.clone()),
            );
        }
        self.settled.insert(request.id.clone());
    }

    fn deny(
        &mut self,
        request: &EventEnvelope,
        answer: Option<&EventEnvelope>,
        message: &str,
        ctx: &mut Ctx,
    ) {
        let mut causes = vec![request.id.as_str()];
        if let Some(answer) = answer {
            causes.push(&answer.id);
        }
        ctx.emit(
            "decision",
            EventDraft::new(
                DECISION,
                &causes,
                json!({"held":request.id,"verdict":"denied"}),
            )
            .with_reason(message),
        );
        if !from_expert(request) {
            ctx.emit("verdict", EventDraft::new(ce::TOOL_EXEC_COMPLETED, &causes, json!({
                "call":request.payload["call"],"status":"error",
                "error":{"code":"operation.denied","message":message,"blame":"request","retryable":false,"transient":false}
            })));
        }
        self.settled.insert(request.id.clone());
    }

    /// Whether the commands of this request are for this gate to judge.
    fn judges_command(&self, request: &EventEnvelope, tool: &str) -> bool {
        // The gate of the expert has already said that this one is.
        from_expert(request) || self.shell_tools.iter().any(|name| name == tool)
    }

    /// What the rules and the permissions of this conversation say about a
    /// request, before anybody is asked.
    fn standing(&self, request: &EventEnvelope) -> Decision {
        let tool = request.payload["tool"].as_str().unwrap_or_default();
        let arguments = &request.payload["arguments"];
        let grants = self.grants.matchers();
        if self.judges_command(request, tool) {
            let script = arguments["command"].as_str().unwrap_or_default();
            return Invocation::parse(script).decision(&self.rules, &grants, tool, arguments);
        }
        match ToolRule::find(&self.tool_rules, tool) {
            Some(rule)
                if rule.decision == Decision::Prompt
                    && !self.rules_only
                    && rule.granted(&grants, tool, arguments) =>
            {
                Decision::Allow
            }
            Some(rule) => rule.decision,
            None => Decision::Prompt,
        }
    }

    /// Let go of the questions that what was just allowed answers as well, in
    /// the order they were asked. Live permission does not count: it never
    /// answers a question that is already on the screen.
    fn release(&mut self, answer: &EventEnvelope, ctx: &mut Ctx) -> Result<(), String> {
        let mut covered: Vec<_> = self
            .pending
            .values()
            .filter(|pending| self.standing(&pending.request) == Decision::Allow)
            .map(|pending| (pending.request.seq, pending.request.id.clone()))
            .collect();
        covered.sort();
        for (_, id) in covered {
            let Some(pending) = self.pending.remove(&id) else {
                continue;
            };
            if self.stopped(&pending.request, ctx)? {
                self.interrupt(&pending.request, ctx)?;
                continue;
            }
            self.forward(
                &pending.request,
                Some(answer),
                "Covered by what the user has just allowed for this conversation",
                json!({"scope":"flow"}),
                ctx,
            );
        }
        Ok(())
    }

    /// An expert is over: nobody waits for the answers to its questions.
    fn withdraw(&mut self, notice: &EventEnvelope, ctx: &mut Ctx) {
        let job = &notice.payload["job"];
        let mut over: Vec<_> = self
            .pending
            .values()
            .map(|pending| &pending.request)
            .filter(|request| from_expert(request) && request.payload["job"] == *job)
            .map(|request| (request.seq, request.id.clone()))
            .collect();
        over.sort();
        for (_, id) in over {
            if self.pending.remove(&id).is_some() {
                self.cancel(&id, "The expert ended before this was decided", ctx);
            }
        }
    }

    /// The one ending of an expert's question that nobody decided.
    fn cancel(&mut self, request: &str, reason: &str, ctx: &mut Ctx) {
        let decision = json!({"held":request,"verdict":"cancelled"});
        ctx.emit(
            "decision",
            EventDraft::new(DECISION, &[request], decision).with_reason(reason),
        );
        self.settled.insert(request.to_owned());
    }

    /// Experts do not outlive the program. Questions that one of them left are
    /// not asked again, and nothing else would end them.
    fn cancel_left_over(&mut self, ctx: &mut Ctx) -> std::io::Result<()> {
        let branch = Branch::of(ctx.log())?;
        let (mut asked, mut decided) = (Vec::new(), HashSet::new());
        let mut restored = false;
        ctx.log().scan_back_headers(|header, _| {
            match header.event_type.as_str() {
                subagent::PERMISSION_REQUESTED => asked.push((header.seq, header.id.clone())),
                DECISION => decided.extend(header.causes.iter().cloned()),
                // A gate says so when it is restored, and has done this before.
                STATE => restored = true,
                ce::STREAM_OPENED | ce::STREAM_RESUMED if restored => return Ok(Some(())),
                _ => {}
            }
            Ok(None)
        })?;
        for (seq, id) in asked.into_iter().rev() {
            if !decided.contains(&id) {
                let reason = match branch.left(seq) {
                    true => "The expert belongs to the conversation that this one branches from",
                    false => "The program ended before this was decided",
                };
                self.cancel(&id, reason, ctx);
            }
        }
        Ok(())
    }

    fn review(&mut self, request: &EventEnvelope, ctx: &mut Ctx) -> Result<(), String> {
        if self.settled.contains(&request.id)
            || self.pending.contains_key(&request.id)
            || ctx
                .log()
                .has_outcome(&request.id)
                .map_err(|e| e.to_string())?
        {
            return Ok(());
        }
        if self.stopped(request, ctx)? {
            self.interrupt(request, ctx)?;
            return Ok(());
        }
        if let Some(problem) = self.invalid.clone() {
            self.deny(
                request,
                None,
                &format!("Operation policy is unavailable: {problem}"),
                ctx,
            );
            return Ok(());
        }
        let tool = request.payload["tool"].as_str().unwrap_or_default();
        if !self.judges_command(request, tool) {
            if let Some(rule) = ToolRule::find(&self.tool_rules, tool).cloned() {
                return self.review_tool(request, tool, &rule, ctx);
            }
            // Existing providers keep their own confirmation and validation.
            ctx.emit(
                "forward",
                EventDraft::new(
                    ce::TOOL_EXEC_STARTED,
                    &[&request.id],
                    request.payload.clone(),
                ),
            );
            self.settled.insert(request.id.clone());
            return Ok(());
        }
        let arguments = &request.payload["arguments"];
        let Some(script) = arguments["command"].as_str() else {
            self.deny(
                request,
                None,
                "A shell operation requires a command string",
                ctx,
            );
            return Ok(());
        };
        let invocation = Invocation::parse(script);
        let decision = self.standing(request);
        if decision == Decision::Forbidden {
            self.deny(
                request,
                None,
                "A configured command rule forbids this operation",
                ctx,
            );
            return Ok(());
        }
        if decision == Decision::Allow {
            self.forward(
                request,
                None,
                "All commands are covered by operation rules",
                json!({"scope":"flow"}),
                ctx,
            );
            return Ok(());
        }
        let live = match self.rules_only {
            true => None,
            false => interface_permissions::allowance(ctx.log(), request, &self.sources.interfaces)
                .map_err(|e| e.to_string())?,
        };
        if let Some(evidence) = live {
            self.forward(
                request,
                None,
                "A contributing source interface has live permission",
                json!({"scope":"interface","evidence":evidence}),
                ctx,
            );
            return Ok(());
        }
        if !self.ask {
            let message = match from_expert(request) {
                true => super::NOBODY_TO_ASK,
                false => "This operation is not granted and the unattended policy does not ask",
            };
            self.deny(request, None, message, ctx);
            return Ok(());
        }
        // An explicit prompt rule outranks a stored allow rule. Do not offer a
        // persistent grant which could never satisfy that configured rule.
        let forced_prompt = invocation.commands.iter().any(|argv| {
            self.rules
                .iter()
                .any(|rule| rule.decision == Decision::Prompt && rule.matches(argv))
        });
        let proposals = if forced_prompt {
            vec![]
        } else {
            invocation.proposals(tool, arguments)
        };
        self.pending.insert(
            request.id.clone(),
            Pending {
                request: request.clone(),
                proposals: proposals.clone(),
            },
        );
        let mut question = json!({
            "request":request.id,"held":request.id,"key":request.id,"tool":tool,
            "summary":format!("Execute this shell operation: {script}"),
            "commands":invocation.commands,"decomposed":invocation.decomposed,"grants":proposals,
            "grantScope":"This flow, including after reopening. Prefix grants do not restrict trailing arguments, working directory, or executable contents."
        });
        if from_expert(request) {
            question["expert"] =
                json!({"name":request.payload["expert"],"job":request.payload["job"]});
        }
        ctx.emit(
            "request",
            EventDraft::new(AUTH_REQUESTED, &[&request.id], question),
        );
        Ok(())
    }

    /// A tool that this gate has a rule for: allowed by it, by the person before,
    /// or asked about.
    fn review_tool(
        &mut self,
        request: &EventEnvelope,
        tool: &str,
        rule: &ToolRule,
        ctx: &mut Ctx,
    ) -> Result<(), String> {
        let arguments = &request.payload["arguments"];
        let allowed = match self.standing(request) {
            Decision::Forbidden => {
                self.deny(request, None, "A configured rule forbids this tool", ctx);
                return Ok(());
            }
            Decision::Allow if rule.decision == Decision::Allow => Some((
                "A configured rule allows this tool",
                json!({"scope":"rule"}),
            )),
            Decision::Allow => Some((
                "The user allowed this tool for the conversation",
                json!({"scope":"flow"}),
            )),
            Decision::Prompt if self.rules_only => None,
            Decision::Prompt => {
                interface_permissions::allowance(ctx.log(), request, &self.sources.interfaces)
                    .map_err(|e| e.to_string())?
                    .map(|evidence| {
                        (
                            "A contributing source interface has live permission",
                            json!({"scope":"interface","evidence":evidence}),
                        )
                    })
            }
        };
        if let Some((reason, evidence)) = allowed {
            self.forward(request, None, reason, evidence, ctx);
            return Ok(());
        }
        if !self.ask {
            let message = "This tool is not allowed, and nobody can be asked here";
            self.deny(request, None, message, ctx);
            return Ok(());
        }
        let proposals = vec![rule.proposal(tool, arguments)];
        self.pending.insert(
            request.id.clone(),
            Pending {
                request: request.clone(),
                proposals: proposals.clone(),
            },
        );
        let mut question = json!({
            "request": request.id, "held": request.id, "key": request.id, "tool": tool,
            "summary": format!("Call {tool} with {arguments}"), "grants": proposals,
        });
        if let Some(origin) = &rule.origin {
            question["origin"] = origin.clone();
        }
        ctx.emit(
            "request",
            EventDraft::new(AUTH_REQUESTED, &[&request.id], question),
        );
        Ok(())
    }

    fn stopped(&self, request: &EventEnvelope, ctx: &Ctx) -> Result<bool, String> {
        if from_expert(request) {
            // Like a command in the background, an expert there goes on when
            // the person interrupts, and what it asks can still be answered.
            if request.payload["background"] == true {
                return Ok(false);
            }
            // Otherwise the call that waits for the expert is what was stopped.
            // It has ended, too, when the person moved it to the background.
            let sent = request.causes.first().ok_or("no call sent this expert")?;
            let sent = ctx.log().get(sent).map_err(|e| e.to_string())?;
            let sent = sent.ok_or("the call that sent this expert is not recorded")?;
            return Ok(match ending(ctx.log(), &sent).map_err(|e| e.to_string())? {
                Some(ending) => ending.payload["result"]["background"] != true,
                // The receipt of a move may still be on its way.
                None if moved(ctx.log(), &sent).map_err(|e| e.to_string())? => false,
                None => interruption::covers(ctx.log(), &sent).map_err(|e| e.to_string())?,
            });
        }
        if ctx
            .log()
            .has_outcome(&request.id)
            .map_err(|e| e.to_string())?
        {
            return Ok(true);
        }
        interruption::covers(ctx.log(), request).map_err(|e| e.to_string())
    }

    fn interrupt(&mut self, request: &EventEnvelope, ctx: &mut Ctx) -> Result<(), String> {
        if from_expert(request) {
            let reason = "The user stopped the expert before this was decided";
            self.cancel(&request.id, reason, ctx);
            return Ok(());
        }
        if !ctx
            .log()
            .has_outcome(&request.id)
            .map_err(|e| e.to_string())?
        {
            ctx.emit(
                "interrupted",
                EventDraft::new(
                    ce::INTERRUPTED,
                    &[&request.id],
                    interruption::not_run("user", request),
                )
                .with_reason("The user stopped this operation before authorization completed"),
            );
        }
        self.settled.insert(request.id.clone());
        Ok(())
    }

    fn answer(&mut self, answer: &EventEnvelope, ctx: &mut Ctx) -> Result<(), String> {
        if !self.controllers.contains(&answer.source) {
            return Ok(());
        }
        if let Some(problem) = &self.invalid {
            return Err(format!("Operation policy is unavailable: {problem}"));
        }
        if answer.payload["channel"] == CHANNEL {
            if answer.payload["action"] == "revoke" {
                if let Some(id) = answer.payload["grant"].as_str() {
                    if self.grants.grants.remove(id).is_some() {
                        self.publish(
                            Some(answer),
                            "The user revoked a flow-scoped operation grant",
                            ctx,
                        );
                    }
                }
            }
            return Ok(());
        }
        let scoped = answer.payload["channel"] == super::ANSWER_CHANNEL;
        if !scoped && answer.payload["channel"] != trust_policy::AUTH_CHANNEL {
            return Ok(());
        }
        if let Some(scope) = answer
            .payload
            .get("scope")
            .or_else(|| scoped.then_some(&Value::Null))
        {
            if !matches!(scope.as_str(), Some("once" | "flow")) {
                ctx.emit(
                    "decision",
                    EventDraft::new(
                        DECISION,
                        &[&answer.id],
                        json!({
                            "verdict":"denied", "answer":answer.id,
                            "error":"Authorization scope must be once or flow when supplied"
                        }),
                    )
                    .with_reason(
                        "Rejected an invalid answer without consuming the pending authorization",
                    ),
                );
                return Ok(());
            }
        }
        let Some(id) = answer.payload["request"].as_str() else {
            return Ok(());
        };
        let Some(question) = ctx.log().get(id).map_err(|e| e.to_string())? else {
            return Ok(());
        };
        if question.event_type == AUTH_REQUESTED {
            let Some(request_id) = question.payload["request"].as_str() else {
                return Ok(());
            };
            let Some(pending) = self.pending.remove(request_id) else {
                return Ok(());
            };
            if self.stopped(&pending.request, ctx)? {
                self.interrupt(&pending.request, ctx)?;
                return Ok(());
            }
            // The host answers for an expert's gate, and says what was decided
            // and by whom. A person's answer gives no reason.
            let said = answer.payload["reason"].as_str();
            if answer.payload["approve"] != true {
                let refused =
                    "The user refused this operation. Do not retry it through another tool.";
                self.deny(&pending.request, Some(answer), said.unwrap_or(refused), ctx);
            } else if answer.payload["scope"] == "flow" && pending.proposals.is_empty() {
                self.deny(
                    &pending.request,
                    Some(answer),
                    "This configured prompt cannot be replaced with a persistent allow rule",
                    ctx,
                );
            } else {
                if answer.payload["scope"] == "flow" {
                    self.save_grant(answer, &question, pending.proposals, ctx);
                }
                self.forward(
                    &pending.request,
                    Some(answer),
                    said.unwrap_or("The user approved this operation"),
                    json!({"scope":answer.payload["scope"].as_str().unwrap_or("once")}),
                    ctx,
                );
                if answer.payload["scope"] == "flow" {
                    self.release(answer, ctx)?;
                }
            }
        } else if question.event_type == skill_library::asking::AUTH_REQUESTED
            && answer.payload["approve"] == true
            && answer.payload["scope"] == "flow"
        {
            // The next one is another skill
            ctx.emit(
                "decision",
                EventDraft::new(
                    DECISION,
                    &[&answer.id],
                    json!({
                        "verdict":"denied", "answer":answer.id,
                        "error":"Each skill is asked about, so this can only be allowed once"
                    }),
                )
                .with_reason(
                    "Rejected an invalid answer without consuming the pending authorization",
                ),
            );
        } else if matches!(
            question.event_type.as_str(),
            trust_policy::AUTH_REQUESTED
                | browser_tools::AUTH_REQUESTED
                | expert_definitions::AUTH_REQUESTED
                | skill_library::asking::AUTH_REQUESTED
        ) && question.seq > self.restored_through
            && self.answered_questions.insert(question.id.clone())
        {
            let Some(request_id) = question.payload["request"].as_str() else {
                return Ok(());
            };
            let Some(request) = ctx.log().get(request_id).map_err(|e| e.to_string())? else {
                return Ok(());
            };
            if self.stopped(&request, ctx)? {
                return Ok(());
            }
            let mut payload = answer.payload.clone();
            payload["channel"] = json!(trust_policy::AUTH_CHANNEL);
            if payload["approve"] == true && payload["scope"] == "flow" && !self.rules_only {
                let tool = request.payload["tool"]
                    .as_str()
                    .ok_or("authorization request has no tool")?;
                self.save_grant(
                    answer,
                    &question,
                    vec![GrantMatcher::ExactArguments {
                        tool: tool.into(),
                        arguments: request.payload["arguments"].clone(),
                        effects: question.payload.get("effects").cloned(),
                    }],
                    ctx,
                );
            }
            // Explicit once/flow approvals must not become permanent trust.
            // An older answer with no scope keeps the existing trust semantics.
            if matches!(payload["scope"].as_str(), Some("once" | "flow")) {
                payload["persistTrust"] = json!(false);
            }
            ctx.emit(
                "answered",
                EventDraft::new(ce::EXTERNAL_INPUT, &[&answer.id], payload),
            );
        }
        Ok(())
    }

    fn save_grant(
        &mut self,
        answer: &EventEnvelope,
        question: &EventEnvelope,
        matchers: Vec<GrantMatcher>,
        ctx: &mut Ctx,
    ) {
        self.grants.grants.insert(
            answer.id.clone(),
            FlowGrant {
                matchers,
                question: question.id.clone(),
                interface: answer.payload["interface"].as_str().map(str::to_owned),
            },
        );
        self.publish(
            Some(answer),
            "The user saved an operation grant in this flow",
            ctx,
        );
    }
}

impl Component for OperationPolicy {
    fn restore(&mut self, ctx: &mut Ctx) {
        self.restored_through = ctx.log().snapshot_end();
        if let Err(error) = self.cancel_left_over(ctx) {
            ctx.fail("cancel questions of experts", error.to_string(), &[]);
            return;
        }
        if self.rules_only {
            return;
        }
        match read_grants(ctx.log(), &self.sources.operations) {
            Ok(grants) => {
                self.grants = grants;
                self.publish(
                    None,
                    "Rebuilt flow grants without restoring pending calls or interface permission",
                    ctx,
                );
            }
            Err(error) => {
                self.invalid = Some(error.to_string());
                ctx.fail("restore flow grants", error.to_string(), &[]);
            }
        }
    }

    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        let result = match port {
            "review" => self.review(event, ctx),
            "experts" if from_expert(event) => self.review(event, ctx),
            "experts" if event.event_type == subagent::PERMISSION_WITHDRAWN => {
                self.withdraw(event, ctx);
                Ok(())
            }
            "answer" => self.answer(event, ctx),
            "control" => {
                let pending = std::mem::take(&mut self.pending);
                for (id, pending) in pending {
                    match self.stopped(&pending.request, ctx) {
                        Ok(true) => {
                            if let Err(error) = self.interrupt(&pending.request, ctx) {
                                ctx.fail(
                                    "settle stopped operation",
                                    error,
                                    std::slice::from_ref(&id),
                                );
                                return;
                            }
                        }
                        Ok(false) => {
                            self.pending.insert(id, pending);
                        }
                        Err(error) => {
                            ctx.fail("read operation outcome", error, std::slice::from_ref(&id));
                            return;
                        }
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(error) = result {
            ctx.fail(
                "operation authorization",
                error,
                std::slice::from_ref(&event.id),
            );
        }
    }
}
