import assert from 'node:assert/strict';
import fs from 'node:fs';

const source = fs.readFileSync(new URL('../64gram/Telegram/SourceFiles/integration/checkin_bridge.cpp', import.meta.url), 'utf8');
const wrapper = source.match(/return R"JS\(([\s\S]*?)\)JS" \+ arguments \+ "\);";/)?.[1];
assert.ok(wrapper, 'Production eval wrapper was not found');
const cases = [
  { name: 'object and unicode', script: "return { text: '中文🍎', count: 42 };", result: { text: '中文🍎', count: 42 } },
  { name: 'multiline comments and await', script: '// Keep the next line\nawait new Promise(r => setTimeout(r, 5));\nreturn [1, 2];', result: [1, 2] },
  { name: 'undefined', script: 'return undefined;', result: null, value_type: 'undefined' },
  { name: 'null', script: 'return null;', result: null, value_type: 'object' },
  { name: 'boolean', script: 'return false;', result: false },
  { name: 'syntax error', script: 'return {;', code: 'script_error' },
  { name: 'thrown error', script: "throw new Error('expected fixture error');", code: 'script_error' },
  { name: 'promise rejection', script: "await Promise.reject(new Error('expected rejection'));", code: 'script_error' },
  { name: 'circular object', script: 'const x = {}; x.self = x; return x;', code: 'script_error' },
  { name: 'bigint serialization', script: 'return 1n;', code: 'script_error' },
  { name: 'throw null', script: 'throw null;', code: 'script_error' },
  { name: 'oversized result', script: "return 'x'.repeat(262145);", code: 'result_too_large' },
];
const attendanceScript = fs.readFileSync(new URL('../assets/oa-open-attendance.js', import.meta.url), 'utf8');
const webviewCases = cases.concat([
  { name: 'attendance navigation', script: attendanceScript, attendance: true, frozen: false,
    setup: `document.body.innerHTML = '<button id="entry">去打卡</button>';
      document.getElementById('entry').onclick = () => {
        document.body.innerHTML = '<div>考勤 打卡 请假 补卡 加班 历史</div><button id="submit" disabled>下班打卡</button>';
        document.getElementById('submit').onclick = () => { throw new Error('Must not submit attendance'); };
      };` },
  { name: 'already on attendance page', script: attendanceScript, attendance: true, frozen: false,
    setup: `document.body.innerHTML = '<div>考勤 打卡 请假 补卡 加班 历史</div><button disabled>上班打卡</button>';` },
  { name: 'frozen attendance page', script: attendanceScript, attendance: true, frozen: true,
    setup: `document.body.innerHTML = '<div>考勤已冻结</div>';` },
  { name: 'ambiguous attendance entry', script: attendanceScript, code: 'script_error',
    setup: `document.body.innerHTML = '<button>考勤</button><button>考勤</button>';` },
]);
function codeFor(test, index) {
  return (test.setup || '') + '\n' + wrapper + JSON.stringify([`fixture-${index}`, test.script]) + ');';
}
function verify(test, index, message) {
  assert.equal(message.checkin_eval, `fixture-${index}`);
  const payload = message.payload;
  assert.equal(payload.status, test.code ? 'error' : 'ok', test.name);
  if (test.code) assert.equal(payload.code, test.code, test.name);
  else if (test.attendance) {
    assert.equal(payload.result.stage, 'attendance_page', test.name);
    assert.equal(payload.result.frozen, test.frozen, test.name);
    if (!test.frozen) assert.equal(payload.result.buttons[0].disabled, true, test.name);
  } else assert.deepEqual(payload.result, test.result, test.name);
  if (test.value_type) assert.equal(payload.value_type, test.value_type, test.name);
  if (test.name === 'thrown error') assert.match(payload.stack, /expected fixture error/);
}
if (process.argv[2] === '--export') {
  fs.writeFileSync(process.argv[3], JSON.stringify(webviewCases.map((test, index) => ({ ...test, code: codeFor(test, index) }))));
} else if (process.argv[2] === '--verify-webview2') {
  const messages = fs.readFileSync(process.argv[3], 'utf8').trim().split(/\r?\n/).map(line => JSON.parse(line));
  assert.equal(messages.length, webviewCases.length);
  messages.forEach((message, index) => verify(webviewCases[index], index, message));
  console.log(`${webviewCases.length} real WebView2 eval cases passed`);
} else {
  globalThis.document = { title: 'Fixture' };
  globalThis.location = { href: 'https://fixture.invalid/attendance?private=value#fragment' };
  for (const [index, test] of cases.entries()) {
    const messages = [];
    globalThis.window = { external: { invoke: text => messages.push(JSON.parse(text)) } };
    await eval(codeFor(test, index));
    assert.equal(messages.length, 1, test.name);
    verify(test, index, messages[0]);
  }
  console.log(`${cases.length} production eval wrapper cases passed`);
}
