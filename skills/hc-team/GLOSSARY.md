# hc-team

Multi-harness agent team orchestration: defining team presets, running coordinated multi-agent sessions in Herdr, tracking slices and verification gates, and routing interrupts back to the coordinator.

## Language

### Team shape

**Preset**:
A named reusable team definition specifying its **Roles**, stage order, and default runtime settings.
_Avoid_: Template, config, squad file

**Role**:
One named specialist slot in a **Preset** (such as a writer, designer, or **Verifier**), with its own command, responsibilities, and stage dependencies.
_Avoid_: Worker type, persona (unless naming the `persona` role), agent profile

**Overlay**:
A project-local override file that customizes one **Preset** for a specific repository without duplicating the global **Preset**.
_Avoid_: Project preset, local patch, fork

**Route**:
A named model and harness assignment resolved for a **Role** at launch or fallback time.
_Avoid_: Profile, backend, alias

**Synced model**:
A model catalog entry read from a harness's own settings (Pi `enabledModels`, Claude Code `settings.json`) on every load rather than declared in `_routes.json`.
_Avoid_: Auto model, discovered model, scoped model

**Verifier**:
A downstream review or QA **Role** that checks a completed **Slice** and emits a pass or fail verdict.
_Avoid_: Reviewer (when naming any QA role), checker, gatekeeper

### Active execution

**Run**:
One live execution of a **Preset** (optionally coordinated by a parent session, or standalone via `--no-parent`), identified by a six-character run id.
_Avoid_: Session, swarm, job

**Slice**:
One tracked unit of work dispatched to a **Role** inside a **Run**, carrying its goal, acceptance check, **Write-Set**, and verification rounds.
_Avoid_: Task, ticket, PR, step

**Write-Set**:
The declared file globs a **Slice** is allowed to edit so concurrent **Slices** in the same repository do not collide.
_Avoid_: Scope, lock list, owned files

**Lease**:
A time-bounded exclusive or shared claim on a shared resource (such as workspace compilation) or file inside a **Run**.
_Avoid_: Mutex, token, reservation

**Mailbox**:
The deferred per-**Role** queue that holds non-urgent peer messages until the recipient finishes its current turn or calls ready.
_Avoid_: Inbox file, chat log, buffer

**PO Digest**:
The batched, coalesced status summary delivered to the coordinator instead of per-event terminal interrupts.
_Avoid_: Notification, report, heartbeat

**Human Need**:
A tracked choice or blocker that only a person can settle, raised inside a **Run** or by a standalone session.
_Avoid_: Question, escalation, prompt

**Decision Card**:
The common form in which a **Human Need** or an ADE report's decision or form is shown to a person, whichever store owns it.
_Avoid_: Ticket, request, notification

**Decision**:
A recorded architectural or product choice inside a **Run** with an importance score that determines whether the coordinator, an advisor, or the human decides.
_Avoid_: ADR (within a run), note, rule
