// node --test tests/frontend/*.test.cjs
const test = require('node:test');
const assert = require('node:assert/strict');
const { lineChanges, mergeText, mergeWorkspaceFiles, editorEdits } = require('../../frontend/js/mcp-merge.js');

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
    { text: '#![no_std] // one two three\n\nfn a() {}\n// agent\n', conflict: false },
  );
});

test('changes on neighbouring lines keep both', () => {
  assert.deepEqual(merge('a\nb\nc', 'a1\nb\nc', 'a\nb2\nc'), { text: 'a1\nb2\nc', conflict: false });
  assert.deepEqual(merge('a\nb\nc', 'a1\nb\nc', 'new\na\nb\nc'), { text: 'new\na1\nb\nc', conflict: false });
});

test('lines added in the same place are all kept', () => {
  assert.deepEqual(merge('a\nb', 'a\nmine\nb', 'a\ntheirs\nb'), { text: 'a\nmine\ntheirs\nb', conflict: false });
  assert.deepEqual(merge('a\nb', 'a\nsame\nb', 'a\nsame\nb'), { text: 'a\nsame\nb', conflict: false });
});

test('a line both changed stays as the user has it', () => {
  assert.deepEqual(merge('a\nb\nc\nd', 'a\nmine\nc\nd', 'a\ntheirs\nc\nd2'), { text: 'a\nmine\nc\nd2', conflict: true });
  assert.deepEqual(merge('a\nb\nc\nd\ne', 'a\nm\nm\nm\ne', 'a\nb\nt\nd\nt2'), { text: 'a\nm\nm\nm\nt2', conflict: true });
  assert.deepEqual(merge('a\nb\nc', 'a\nboth\nc', 'a\nboth\nc3'), { text: 'a\nboth\nc3', conflict: false });
});

test('whole files', () => {
  const base = { kept: '1', theirs: '1', mine: '1', gone: '1', deletedByMe: '1', deletedByThem: '1', editedThenDeleted: '1', deletedThenEdited: '1' };
  const mine = { kept: '1', theirs: '1', mine: '2', gone: '1', deletedByThem: '1', editedThenDeleted: '2', added: 'a' };
  const theirs = { kept: '1', theirs: '2', mine: '1', deletedByMe: '1', deletedThenEdited: '2', agent: 'b' };
  delete theirs.gone;
  assert.deepEqual(mergeWorkspaceFiles(base, mine, theirs), {
    files: { kept: '1', theirs: '2', mine: '2', editedThenDeleted: '2', deletedThenEdited: '2', added: 'a', agent: 'b' },
    conflict: false,
  });
  assert.deepEqual(mergeWorkspaceFiles(undefined, { a: '1' }, { b: '2' }), { files: { b: '2' }, conflict: false });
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
