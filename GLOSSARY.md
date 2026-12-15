# Herdr Mods

The `hj-*` panels and dialogs this repo adds to the Herdr app, and the settings that shape them.

## Language

### Settings

**Mod**:
One self-contained panel, dialog or handler added to the Herdr window.
_Avoid_: Plugin, extension, mode

**Mod Settings**:
The values a person can change to shape one **Mod**, stored once per machine and owned by that **Mod**.
_Avoid_: Config, preferences, options

**Mod Configs**:
The one dialog where the **Mod Settings** of every **Mod** are edited.
_Avoid_: Settings panel, HJ Config, hub

**Settings Declaration**:
A **Mod**'s own description of its **Mod Settings**: what each one is, its default, and how it is edited in **Mod Configs**.
_Avoid_: Schema, manifest, settings tab

### Projects

**Project**:
The repository a space is working in, the unit that **Project Overrides** and **Project Data** belong to.
_Avoid_: Workspace, folder, repo

**Project Override**:
A value kept inside a **Project** that replaces one **Mod Settings** value while that **Project** is current.
_Avoid_: Project config, local settings, workspace settings

**Project Data**:
Files a **Mod** keeps inside a **Project**, never committed, that hold what the **Mod** needs to know about that **Project**.
_Avoid_: Init settings, project config

**Init Action**:
A step a **Mod** declares that creates its **Project Data**, either by a fixed command or by asking an agent to write it.
_Avoid_: Setup, onboarding, scaffold

**Overlay**:
hj-team's **Project Data**: the part of a team preset that differs in one **Project**.
_Avoid_: Project preset

### Decisions

**Decision Inbox**:
The **Mod** that gathers every **Decision Card** from all runs, standalone sessions and reports for one person to answer. Its screen name is 결정함.
_Avoid_: Mailbox, notification center, 사람 확인 필요

**Outbox**:
The answered **Decision Cards** whose agent has not yet confirmed receipt. Its screen name is 전달 대기.
_Avoid_: Queue, pending decisions
