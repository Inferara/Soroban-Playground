// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const { lineChanges, mergeText, mergeWorkspaceFiles, notAppliedSummary, editorEdits } = require('../../frontend/js/mcp-merge.js');

const merge = (base, mine, theirs) => mergeText(base, mine, theirs);

test('changes turn one text into the other', () => {
  const texts = ['', 'a', 'a\n', 'a\nb\nc', 'a\nc', 'x\na\nb\nc\n', 'c\nb\na', 'a\nb\nb\nc\nd', '\n\n'];
  texts.forEach((from) => texts.forEach((to) => {
    const lines = from.split('\n');
    let shift = 0;
    const result = [...lines];
    lineChanges(lines, to.split('\n')).forEach(({ start, end, lines: added }) => {
      result.splice(start + shift, end - start, ...added);
      shift += added.length - (end - start);
    });
    assert.equal(result.join('\n'), to, JSON.stringify([from, to]));
  }));
});

test('typing at the top while an agent adds a line at the bottom keeps both', () => {
  assert.deepEqual(
    merge('#![no_std]\n\nfn a() {}\n', '#![no_std] // one two three\n\nfn a() {}\n', '#![no_std]\n\nfn a() {}\n// agent\n'),
    { text: '#![no_std] // one two three\n\nfn a() {}\n// agent\n', notApplied: [] },
  );
});

test('changes on neighbouring lines keep both', () => {
  assert.deepEqual(merge('a\nb\nc', 'a1\nb\nc', 'a\nb2\nc'), { text: 'a1\nb2\nc', notApplied: [] });
  assert.deepEqual(merge('a\nb\nc', 'a1\nb\nc', 'new\na\nb\nc'), { text: 'new\na1\nb\nc', notApplied: [] });
});

test('lines added in the same place are all kept', () => {
  assert.deepEqual(merge('a\nb', 'a\nmine\nb', 'a\ntheirs\nb'), { text: 'a\nmine\ntheirs\nb', notApplied: [] });
  assert.deepEqual(merge('a\nb', 'a\nsame\nb', 'a\nsame\nb'), { text: 'a\nsame\nb', notApplied: [] });
});

test('a line both changed stays as the user has it, and the agent can be told', () => {
  assert.deepEqual(merge('a\nb\nc\nd', 'a\nmine\nc\nd', 'a\ntheirs\nc\nd2'), {
    text: 'a\nmine\nc\nd2',
    notApplied: [{ line: 2, yours: ['theirs'], kept: ['mine'] }],
  });
  assert.deepEqual(merge('a\nb\nc\nd\ne', 'a\nm\nm\nm\ne', 'a\nb\nt\nd\nt2'), {
    text: 'a\nm\nm\nm\nt2',
    notApplied: [{ line: 3, yours: ['t'], kept: ['m'] }],
  });
  // Lines in a row are one entry, at the place they have now.
  assert.deepEqual(merge('a\nb\nc\nd', 'new\na\nm1\nm2\nd', 'a\nt1\nt2\nd'), {
    text: 'new\na\nm1\nm2\nd',
    notApplied: [{ line: 3, yours: ['t1', 't2'], kept: ['m1', 'm2'] }],
  });
  // More or fewer lines than there were.
  assert.deepEqual(merge('a\nb\nc', 'a\nm1\nm2\nc', 'a\ntheirs\nc'), {
    text: 'a\nm1\nm2\nc',
    notApplied: [{ line: 2, yours: ['theirs'], kept: ['m1', 'm2'] }],
  });
  assert.deepEqual(merge('a\nb\nc', 'a\nc', 'a\ntheirs\nc'), {
    text: 'a\nc',
    notApplied: [{ line: 2, yours: ['theirs'], kept: [] }],
  });
  assert.deepEqual(merge('a\nb\nc', 'a\nboth\nc', 'a\nboth\nc3'), { text: 'a\nboth\nc3', notApplied: [] });
});

test('an agent that writes LF does not change every line of a file with CRLF', () => {
  assert.deepEqual(merge('a\r\nb\r\nc\r\n', 'a1\r\nb\r\nc\r\n', 'a\nb\nc\nd\n'), { text: 'a1\r\nb\r\nc\r\nd\r\n', notApplied: [] });
  const model = { getValue: () => 'a\r\nb\r\nc', getLineMaxColumn: () => 2 };
  assert.deepEqual(editorEdits(model, 'a\nb\nc'), []);
  assert.equal(editorEdits(model, 'a\nb2\nc').length, 1);
});

test('whole files', () => {
  const base = { kept: '1', theirs: '1', mine: '1', gone: '1', deletedByMe: '1', deletedByThem: '1', editedThenDeleted: '1', deletedThenEdited: '1' };
  const mine = { kept: '1', theirs: '1', mine: '2', gone: '1', deletedByThem: '1', editedThenDeleted: '2', added: 'a' };
  const theirs = { kept: '1', theirs: '2', mine: '1', deletedByMe: '1', deletedThenEdited: '2', agent: 'b' };
  delete theirs.gone;
  assert.deepEqual(mergeWorkspaceFiles(base, mine, theirs), {
    files: { kept: '1', theirs: '2', mine: '2', editedThenDeleted: '2', deletedThenEdited: '2', added: 'a', agent: 'b' },
    notApplied: [{ path: 'editedThenDeleted' }],
  });
  assert.deepEqual(mergeWorkspaceFiles({ a: '1', b: '1' }, { a: '1', b: 'm' }, { a: '1', b: 't' }), {
    files: { a: '1', b: 'm' },
    notApplied: [{ path: 'b', line: 1, yours: ['t'], kept: ['m'] }],
  });
  assert.deepEqual(mergeWorkspaceFiles(undefined, { a: '1' }, { b: '2' }), { files: { b: '2' }, notApplied: [] });
});

test('an agent is told no more than it needs', () => {
  assert.deepEqual(notAppliedSummary([{ path: 'a' }, { path: 'b', line: 1, yours: ['x'.repeat(400)], kept: Array(30).fill('y') }]), [
    { path: 'a' },
    { path: 'b', line: 1, yours: ['x'.repeat(300)], kept: [...Array(20).fill('y'), '(10 more lines)'] },
  ]);
  const many = [...Array(50).fill({ path: 'a' }), { path: 'b' }];
  assert.deepEqual(notAppliedSummary(many), [...Array(20).fill({ path: 'a' }), { path: 'b' }]);
});

test('the editor edits turn its text into the new one', () => {
  const apply = (text, edits) => {
    const lines = text.split('\n');
    const offset = (line, column) => lines.slice(0, line - 1).reduce((sum, l) => sum + l.length + 1, 0) + column - 1;
    return [...edits].reverse().reduce((result, { range, text: added }) => (
      result.slice(0, offset(range.startLineNumber, range.startColumn)) + added
      + result.slice(offset(range.endLineNumber, range.endColumn))
    ), text);
  };
  const texts = ['', 'a', 'a\n', 'a\nb', 'b', 'a\nb\nc\n', 'x\nb\nc\nd', 'a\nc', '\n'];
  texts.forEach((from) => texts.forEach((to) => {
    const model = { getValue: () => from, getLineMaxColumn: (line) => from.split('\n')[line - 1].length + 1 };
    assert.equal(apply(from, editorEdits(model, to)), to, JSON.stringify([from, to]));
  }));
});
