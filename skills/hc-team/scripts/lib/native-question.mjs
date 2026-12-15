import { recommendation } from './human-cards.mjs';

// A null result leaves the native prompt in charge. Only accept fields whose
// meaning survives a single-choice team_human ask; never forward hook metadata.
const only = (value, keys) => value !== null && typeof value === 'object' && !Array.isArray(value)
  && Object.keys(value).every(key => keys.includes(key));

// Unlike an interactive answer, the question and every option are persisted.
// Check the original string for controls before trimming or normalizing it.
const controls = /[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}]/u;
const credential = /pass ?(?:word|phrase|code)|api ?(?:key|키)|private ?key|secret|credential|bearer|token|비밀|암호|패스워드|토큰|시크릿|개인 ?키/iu;
const accessCode = /\b(?:otp|pin)(?:code)?\b|(?:verification|recovery|auth|one ?time|2fa) ?code|(?:인증|일회용) ?(?:코드|번호)/iu;
const privateValue = /https?:\/\/\S+[?@]|@[^\s@]{1,253}\.|\b(?:sk-|gh[pousr]_|github_pat_)[a-z0-9_-]{12,}/iu;
function line(value) {
  if (typeof value !== 'string' || controls.test(value)) return null;
  const text = value.trim();
  const normalized = text.normalize('NFKC');
  const words = normalized.replace(/[\s_\p{Pd}]+/gu, ' ');
  return text && !credential.test(words) && !accessCode.test(words) && !privateValue.test(normalized) ? text : null;
}

const off = (item, key) => !Object.hasOwn(item, key) || item[key] === false;

function singleChoice(harness, event) {
  const input = harness === 'agy' ? event?.toolCall?.args : event?.tool_input;
  if (!only(input, harness === 'cursor' ? ['title', 'questions'] : ['questions']) ||
      !Array.isArray(input.questions) || input.questions.length !== 1) return null;
  const [item] = input.questions;
  if (!Array.isArray(item?.options) || item.options.length < 2) return null;
  switch (harness) {
    case 'agy':
      if (event.hookEventName !== 'PreToolUse' || event.toolCall.name !== 'ask_question' ||
          !only(item, ['question', 'options', 'is_multi_select']) || !off(item, 'is_multi_select')) return null;
      return item;
    case 'cursor':
      if (event.hook_event_name !== 'preToolUse' || event.tool_name !== 'AskQuestion' ||
          !only(item, ['id', 'prompt', 'options', 'allow_multiple']) || !line(item.id) || !off(item, 'allow_multiple')) return null;
      return { question: item.prompt, options: item.options, ...(Object.hasOwn(input, 'title') && { header: input.title }) };
    case 'claude':
      if (event.hook_event_name !== 'PreToolUse' || event.tool_name !== 'AskUserQuestion' || item.options.length > 4 ||
          !only(item, ['header', 'question', 'options', 'multiSelect']) || !off(item, 'multiSelect')) return null;
      return item;
    case 'codex':
      if (event.hook_event_name !== 'PreToolUse' || event.tool_name !== 'request_user_input' || item.options.length > 3 ||
          !only(item, ['id', 'header', 'question', 'options', 'isOther', 'isSecret']) || !line(item.id) ||
          !off(item, 'isOther') || !off(item, 'isSecret')) return null;
      return item;
    default: return null;
  }
}

export function nativeQuestion(harness, event) {
  const item = singleChoice(harness, event);
  if (!item) return null;
  const question = line(item.question), context = line(item.header);
  if (!question || (Object.hasOwn(item, 'header') && !context)) return null;
  const agy = harness === 'agy', cursor = harness === 'cursor';
  const options = [];
  for (const raw of item.options) {
    const option = agy ? { label: raw } : raw;
    if (!only(option, cursor ? ['id', 'label'] : ['label', 'description'])) return null;
    const label = line(option.label), summary = line(option.description);
    if (!label || (Object.hasOwn(option, 'description') && !summary)) return null;
    const id = cursor ? line(option.id) : 'ABCDEFGHIJKLMNOPQRSTUVWXYZ'[options.length] ?? String(options.length + 1);
    if (!id) return null;
    // Cursor IDs must survive the card's ID + optional rationale format intact.
    if (cursor && (id !== option.id || id.startsWith('-') || recommendation({ recommend: id }).id !== id)) return null;
    options.push({ id, label, ...(summary && { summary }) });
  }
  // Cursor identifies choices itself. team_human matches their IDs case-insensitively.
  if (cursor && new Set(options.map(o => o.id.toLowerCase())).size !== options.length) return null;

  // agy specifies a prefix, the other three tools a suffix. Neither order by
  // itself nor an option's trade-off description supplies a recommendation or why.
  const marker = agy ? '(Recommended) ' : ' (Recommended)';
  const marked = options.filter(({ label }) => agy ? label.startsWith(marker) : label.endsWith(marker));
  const recommended = marked.length === 1 && marked[0] === options[0];
  if (recommended) {
    const first = options[0];
    first.label = (agy ? first.label.slice(marker.length) : first.label.slice(0, -marker.length)).trim();
  }
  if (new Set(options.map(option => option.label.normalize('NFC'))).size !== options.length) return null;
  return {
    question, ...(context && { context }), options, reason: 'preference', whilePending: 'hold',
    ...(recommended && { recommend: options[0].id }),
  };
}
