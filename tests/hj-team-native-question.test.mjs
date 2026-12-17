import assert from 'node:assert/strict';
import test from 'node:test';
import { nativeQuestion } from '../skills/hj-team/scripts/lib/native-question.mjs';
import { parseHumanOptions } from '../skills/hj-team/scripts/lib/projections.mjs';
import { recommendation } from '../skills/hj-team/scripts/lib/human-cards.mjs';

const tools = { claude: 'AskUserQuestion', codex: 'request_user_input' };
function hook(harness, patch = {}) {
  const question = {
    ...(harness === 'claude' ? { multiSelect: false } : { id: 'reading_mode' }),
    question: '어떤 방식으로 읽을까요?', header: '읽기 방식',
    options: [{ label: '이어 읽기', description: '문서 전체를 표시합니다.' },
      { label: '한 절씩', description: '현재 절만 표시합니다.' }],
    ...patch,
  };
  return { hook_event_name: 'PreToolUse', tool_name: tools[harness], tool_input: { questions: [question] },
    session_id: 'unrelated', tool_use_id: 'call-1' };
}

for (const harness of Object.keys(tools)) {
  const convert = patch => nativeQuestion(harness, hook(harness, patch));
  test(`${harness}: only the single-choice ask fields cross the hook boundary`, () => {
    const event = hook(harness);
    const before = structuredClone(event);
    const ask = nativeQuestion(harness, event);
    assert.deepEqual(event, before);
    assert.deepEqual(ask, {
      question: '어떤 방식으로 읽을까요?', context: '읽기 방식', reason: 'preference', whilePending: 'hold',
      options: [{ id: 'A', label: '이어 읽기', summary: '문서 전체를 표시합니다.' },
        { id: 'B', label: '한 절씩', summary: '현재 절만 표시합니다.' }],
    });
    assert.deepEqual(parseHumanOptions(ask.options), [
      { id: 'A', label: '이어 읽기', detail: '문서 전체를 표시합니다.' },
      { id: 'B', label: '한 절씩', detail: '현재 절만 표시합니다.' },
    ]);
    const minimal = hook(harness, { options: [{ label: 'Yes' }, { label: 'No' }] });
    delete minimal.tool_input.questions[0].header;
    delete minimal.tool_input.questions[0].multiSelect;
    const short = nativeQuestion(harness, minimal);
    assert.equal('context' in short, false);
    assert.deepEqual(short.options, [{ id: 'A', label: 'Yes' }, { id: 'B', label: 'No' }]);
  });

  test(`${harness}: a single documented first-label marker is evidence, order and descriptions are not`, () => {
    const picked = convert({ options: [{ label: 'One (Recommended)', description: 'Fast.' }, { label: 'Two' }] });
    assert.equal(picked.recommend, 'A');
    assert.equal(picked.options[0].label, 'One');
    assert.equal(picked.options[0].summary, 'Fast.');
    assert.equal('why' in picked, false);
    for (const [first, second] of [['One', 'Two'], ['Recommended reading', 'Two'], ['One', 'Two (Recommended)'],
      ['One (Recommended)', 'Two (Recommended)']]) {
      assert.equal(convert({ options: [{ label: first, description: '(Recommended)' }, { label: second }] })?.recommend, undefined);
    }
  });

  test(`${harness}: mismatched harnesses, event phases, namespaces and lookalike names stay native`, () => {
    const event = hook(harness);
    const other = harness === 'claude' ? 'codex' : 'claude';
    for (const name of ['pi', other, undefined, '__proto__']) assert.equal(nativeQuestion(name, event), null);
    for (const hook_event_name of [undefined, 'PostToolUse', 'PermissionRequest', 'PreToolUse ']) {
      assert.equal(nativeQuestion(harness, { ...event, hook_event_name }), null);
    }
    for (const tool_name of [undefined, tools[other], `mcp__server__${event.tool_name}`,
      `functions.${event.tool_name}`, `${event.tool_name}_async`, `${event.tool_name}\n`]) {
      assert.equal(nativeQuestion(harness, { ...event, tool_name }), null);
    }
    for (const value of [null, {}, false, 1, 'PreToolUse', []]) assert.equal(nativeQuestion(harness, value), null);
  });

  test(`${harness}: leave forms, multiple answers, previews and malformed structures intact`, () => {
    const event = hook(harness), { questions } = event.tool_input;
    for (const tool_input of [null, JSON.stringify(event.tool_input), { questions: [] }, { questions: [null] },
      { questions: [...questions, ...questions] }, { questions, answers: {} }, { questions, annotations: {} },
      { questions, fields: [] }, { questions, preview: '' }]) {
      assert.equal(nativeQuestion(harness, { ...event, tool_input }), null);
    }
    for (const patch of [{ multiSelect: true }, { multiSelect: 'false' }, { multi_select: true }, { isSecret: true },
      { is_secret: true }, { isOther: true }, { type: 'text' }, { fields: [] }, { preview: 'mock' }, { options: null },
      { options: [] }, { options: [{ label: 'one' }] }, { options: ['yes', 'no'] }, { options: [null, null] },
      { options: [{ label: 'A', preview: '' }, { label: 'B' }] }, { options: [{ label: 'A', value: 'X' }, { label: 'B' }] },
      { options: [{ label: 'A (Recommended)' }, { label: 'A' }] }, { options: [{ label: 'A' }, { label: ' A ' }] }]) {
      assert.equal(convert(patch), null, JSON.stringify(patch));
    }
    const max = harness === 'claude' ? 4 : 3;
    const options = Array.from({ length: max }, (_, i) => ({ label: String(i) }));
    assert.equal(convert({ options }).options.length, max);
    assert.equal(convert({ options: [...options, { label: 'extra' }] }), null);
  });

  test(`${harness}: PIN inside ordinary words is not a credential prompt`, () => {
    const question = 'Which pinning strategy should the spinner use?';
    assert.equal(convert({ question, header: 'Mapping', options: [{ label: 'Pink' }, { label: 'Pine' }] }).question, question);
  });

  test(`${harness}: do not trim away controls, persist secrets, or coerce invalid fields`, () => {
    for (const value of [null, {}, 1, true, '', '   ', '\u00a0', 'x\n', '\tA', 'a\0b', '\x1b[0m', 'a\u0085b',
      'a\u2028b', '\u200b', '\u202eabc', 'Password?', 'API_KEY', 'API 키', '인증 코드', 'OTP', 'Bearer sample',
      'Which one-time code did you receive?', '일회용 코드가 무엇인가요?', '2FA code?', '입력할 PIN 번호를 선택하세요.',
      'OTP_CODE', 'API  key', 'one_time_code', 'one‑time code', '2FA-code', 'PIN_CODE', '일회용_코드', '인증  번호',
      'access_token', '개인키', '비밀번호', 'https://user@example.test/', 'test@example.test']) {
      for (const patch of [{ question: value }, { header: value }, { options: [{ label: 'one' }, { label: value }] },
        { options: [{ label: 'one', description: value }, { label: 'two' }] }]) {
        assert.equal(convert(patch), null, JSON.stringify(patch));
      }
    }
  });
}

const agyQuestion = { question: '문체?', options: ['(Recommended) 해요체', '합니다체'], is_multi_select: false };
const agyHook = (...questions) => ({ hookEventName: 'PreToolUse', conversationId: 's', stepIdx: 3,
  toolCall: { id: 'call', name: 'ask_question', args: { questions } } });
const cursorQuestion = { id: 'tone', prompt: '문체?', allow_multiple: false,
  options: [{ id: 'casual', label: '해요체 (Recommended)' }, { id: 'formal', label: '합니다체' }] };
const cursorHook = (...questions) => ({ hook_event_name: 'preToolUse', conversation_id: 's', tool_name: 'AskQuestion',
  tool_use_id: 'call', tool_input: { title: '보고서', questions } });

test('agy: the first string uses a recommendation prefix; choices have no imposed four-option limit', () => {
  assert.deepEqual(nativeQuestion('agy', agyHook(agyQuestion)), {
    question: '문체?', reason: 'preference', whilePending: 'hold', recommend: 'A',
    options: [{ id: 'A', label: '해요체' }, { id: 'B', label: '합니다체' }],
  });
  const options = Array.from({ length: 30 }, (_, i) => `Choice ${i}`);
  const ask = nativeQuestion('agy', agyHook({ question: 'Which?', options }));
  assert.equal(new Set(ask.options.map(option => option.id)).size, options.length);
  assert.equal(ask.recommend, undefined);
  assert.equal(nativeQuestion('agy', agyHook({ ...agyQuestion, options: ['One (Recommended)', 'Two'] })).recommend, undefined);
});

test('Cursor: keep option IDs and title, never use the question ID as the recommendation', () => {
  const event = cursorHook(cursorQuestion);
  assert.deepEqual(nativeQuestion('cursor', event), {
    question: '문체?', context: '보고서', reason: 'preference', whilePending: 'hold', recommend: 'casual',
    options: [{ id: 'casual', label: '해요체' }, { id: 'formal', label: '합니다체' }],
  });
  const minimal = cursorHook({ id: 'q', prompt: 'Which?', options: [{ id: 'a', label: 'X' }, { id: 'b', label: 'Y' }] });
  delete minimal.tool_input.title;
  const ask = nativeQuestion('cursor', minimal);
  assert.equal(ask.recommend, undefined);
  assert.equal(ask.context, undefined);
});

for (const [harness, wrap, item, multi, prompt] of [['agy', agyHook, agyQuestion, 'is_multi_select', 'question'],
  ['cursor', cursorHook, cursorQuestion, 'allow_multiple', 'prompt']]) {
  test(`${harness}: exact tool and phase, one plain question, no coercion or secret input`, () => {
    const event = wrap(item);
    const agy = harness === 'agy';
    const invalid = [null, {}, wrap(), wrap(item, item), wrap(null),
      agy ? { ...event, hookEventName: 'preToolUse' } : { ...event, hook_event_name: 'PreToolUse' },
      agy ? { ...event, toolCall: { ...event.toolCall, name: 'mcp__ask_question' } } : { ...event, tool_name: 'ask_question' },
      agy ? { ...event, toolCall: { ...event.toolCall, args: '{}' } } : { ...event, tool_input: { ...event.tool_input, title: '2FA code' } }];
    for (const input of invalid) assert.equal(nativeQuestion(harness, input), null);
    for (const patch of [{ [multi]: true }, { [multi]: 'false' }, { [prompt]: '  ' }, { [prompt]: 'OTP_CODE' },
      { [prompt]: 'a\nb' }, { preview: 'hidden' }, { is_secret: true }, { options: [] }, { options: [item.options[0]] },
      { options: [item.options[0], item.options[0]] }, { options: agy ? cursorQuestion.options : agyQuestion.options }]) {
      assert.equal(nativeQuestion(harness, wrap({ ...item, ...patch })), null, JSON.stringify(patch));
    }
    for (const label of [null, 123, '   ', 'PIN 번호', 'API  key', 'x\t', '인증 코드', '해요체']) {
      const options = [item.options[0], agy ? label : { id: 'other', label }];
      assert.equal(nativeQuestion(harness, wrap({ ...item, options })), null);
    }
  });
}

for (const separator of ['--', '—', '::']) {
  test(`Cursor: ${separator} must not turn the recommended ID into the other choice and a reason`, () => {
    const options = [{ id: `formal ${separator} casual`, label: '해요체 (Recommended)' }, { id: 'formal', label: '합니다체' }];
    const event = cursorHook({ ...cursorQuestion, options });
    assert.deepEqual(recommendation({ options, recommend: options[0].id }), { id: 'formal', why: 'casual' });
    assert.equal(nativeQuestion('cursor', event), null);
  });
}

test('Cursor: an ordinary hyphenated option ID round-trips through the card recommendation', () => {
  const options = [{ id: 'formal-casual', label: '해요체 (Recommended)' }, { id: 'formal', label: '합니다체' }];
  const ask = nativeQuestion('cursor', cursorHook({ ...cursorQuestion, options }));
  assert.deepEqual(recommendation(ask), { id: 'formal-casual', why: null });
});

test('Cursor: ambiguous or malformed identifiers, rich prompts, and async continuations are left alone', () => {
  for (const id of [undefined, '', 'OTP_CODE', 'Casual', 'id\n', 1]) {
    const options = [cursorQuestion.options[0], { id, label: 'Two' }];
    assert.equal(nativeQuestion('cursor', cursorHook({ ...cursorQuestion, options })), null);
  }
  for (const patch of [{ id: '  ' }, { id: 'api_key' }, { prompt_markdown: '**prompt**' }]) {
    assert.equal(nativeQuestion('cursor', cursorHook({ ...cursorQuestion, ...patch })), null);
  }
  const asyncCall = cursorHook(cursorQuestion);
  asyncCall.tool_input.async_original_tool_call_id = 'old';
  assert.equal(nativeQuestion('cursor', asyncCall), null);
});

test('Codex question identifiers are not option IDs or routing keys; secret inputs are never converted', () => {
  const ask = nativeQuestion('codex', hook('codex', { isSecret: false, isOther: false }));
  assert.deepEqual(ask.options.map(option => option.id), ['A', 'B']);
  assert.equal('key' in ask, false);
  for (const id of [' ', 'bad\nid', 'api_key', {}, null]) assert.equal(nativeQuestion('codex', hook('codex', { id })), null);
});
