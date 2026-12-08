// Finds the errors and warnings in what cargo and Scout print, for the console's colours and the
// marks in the editor.

// Whether a line of output starts an error or a warning: 'error', 'warning' or ''.
function outputLineKind(line) {
  if (/^\s*(error(\[\w+\])?: |test .* \.\.\. FAILED|test result: FAILED|thread '.*' .*panicked at |(Compilation|Test|Scout Audit) Errors:)/.test(line)) {
    return 'error';
  }
  return /^\s*warning(\[[\w:-]+\])?: /.test(line) ? 'warning' : '';
}

// The problems that have a place in a file: { severity, message, path, line, column, length }.
function problemsInOutput(output) {
  const lines = String(output).replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, '').split(/\r?\n/);
  const problems = new Map();
  const add = (problem) => {
    // Tests build the contract twice, so its warnings come twice.
    const { path, line, column, message } = problem;
    const key = JSON.stringify([path, line, column, message]);
    if (!problems.has(key)) problems.set(key, problem);
    return problems.get(key);
  };
  let heading = null;
  let placed = null;
  lines.forEach((line, index) => {
    const start = line.match(/^\s*(error|warning)(?:\[[\w:-]+\])?: (.*)$/);
    if (start) {
      heading = { severity: start[1], message: start[2] };
      placed = null;
      return;
    }
    const place = line.match(/^\s*--> (.+):(\d+):(\d+)$/);
    if (place && heading) {
      placed = add({ ...heading, path: place[1], line: Number(place[2]), column: Number(place[3]), length: 0 });
      heading = null;
      return;
    }
    const underline = placed && line.match(/^\s*\|[ _|]*(\^+)/);
    if (underline) {
      placed.length = placed.length || underline[1].length;
      placed = null;
      return;
    }
    const panic = line.match(/^thread '.*' .*panicked at (.+):(\d+):(\d+):$/);
    if (panic) {
      add({ severity: 'error', message: lines[index + 1] || 'This panicked.', path: panic[1], line: Number(panic[2]), column: Number(panic[3]), length: 0 });
    }
  });
  return [...problems.values()];
}

// The last job's problems, and the files it ran on.
let lastJob = { problems: [], files: {} };

function showProblemsInEditor(output, jobFiles) {
  lastJob = { problems: problemsInOutput(output), files: jobFiles };
  markProblemsInOpenFile();
}

// Marks the open file, unless it has changed since the job: the lines wouldn't match.
function markProblemsInOpenFile() {
  const model = editor?.getModel();
  if (!model) return;
  const same = currentFile && lastJob.files[currentFile] === files[currentFile];
  const problems = same ? lastJob.problems.filter((problem) => problem.path === currentFile) : [];
  monaco.editor.setModelMarkers(model, 'cargo', problems.map(({ severity, message, line, column, length }) => ({
    severity: severity === 'error' ? monaco.MarkerSeverity.Error : monaco.MarkerSeverity.Warning,
    message,
    startLineNumber: line,
    startColumn: column,
    endLineNumber: line,
    endColumn: length ? column + length : Math.max(column + 1, line <= model.getLineCount() ? model.getLineMaxColumn(line) : 0),
  })));
}

if (typeof module !== 'undefined') module.exports = { outputLineKind, problemsInOutput };
