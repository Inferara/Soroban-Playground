// Merges what an agent changed over MCP with what the user changed in the browser meanwhile, so
// neither loses the other's edits. `base` is what both started from.

// The changes that turn one list of lines into another: [{ start, end, lines }], where `lines`
// replace the old lines from `start` up to `end`.
function lineChanges(oldLines, newLines) {
  let top = 0;
  while (top < oldLines.length && top < newLines.length && oldLines[top] === newLines[top]) top += 1;
  let oldEnd = oldLines.length;
  let newEnd = newLines.length;
  while (oldEnd > top && newEnd > top && oldLines[oldEnd - 1] === newLines[newEnd - 1]) {
    oldEnd -= 1;
    newEnd -= 1;
  }
  const rows = oldEnd - top;
  const columns = newEnd - top;
  if (!rows && !columns) return [];
  // Too big to compare line by line: one change.
  if (rows * columns > 4_000_000) return [{ start: top, end: oldEnd, lines: newLines.slice(top, newEnd) }];

  // common[i][j] is how many lines the two have in common from here on.
  const common = Array.from({ length: rows + 1 }, () => new Uint32Array(columns + 1));
  for (let i = rows - 1; i >= 0; i -= 1) {
    for (let j = columns - 1; j >= 0; j -= 1) {
      common[i][j] = oldLines[top + i] === newLines[top + j]
        ? common[i + 1][j + 1] + 1
        : Math.max(common[i + 1][j], common[i][j + 1]);
    }
  }
  const changes = [];
  let change = null;
  let i = 0;
  let j = 0;
  while (i < rows || j < columns) {
    if (i < rows && j < columns && oldLines[top + i] === newLines[top + j]) {
      change = null;
      i += 1;
      j += 1;
      continue;
    }
    if (!change) {
      change = { start: top + i, end: top + i, lines: [] };
      changes.push(change);
    }
    if (j >= columns || (i < rows && common[i + 1][j] >= common[i][j + 1])) {
      i += 1;
      change.end = top + i;
    } else {
      change.lines.push(newLines[top + j]);
      j += 1;
    }
  }
  return changes;
}

// Merges two versions of a text. Where both changed the same lines, the user's (`mine`) stay, and
// `conflict` is true.
function mergeText(base, mine, theirs) {
  if (mine === base || mine === theirs) return { text: theirs, conflict: false };
  if (theirs === base) return { text: mine, conflict: false };

  const lines = base.split('\n');
  const myChanges = lineChanges(lines, mine.split('\n'));
  const theirChanges = lineChanges(lines, theirs.split('\n'));
  const apply = (changes, start, end) => {
    const result = [];
    let at = start;
    changes.forEach((change) => {
      result.push(...lines.slice(at, change.start), ...change.lines);
      at = change.end;
    });
    return result.concat(lines.slice(at, end));
  };
  const isBefore = (a, b) => a.end <= b.start && (a.start < b.start || b.end > b.start);

  const merged = [];
  let conflict = false;
  let at = 0;
  const take = (change) => {
    merged.push(...lines.slice(at, change.start), ...change.lines);
    at = change.end;
  };
  while (myChanges.length || theirChanges.length) {
    const [my] = myChanges;
    const [their] = theirChanges;
    if (!their || (my && isBefore(my, their))) {
      take(myChanges.shift());
    } else if (!my || isBefore(their, my)) {
      take(theirChanges.shift());
    } else {
      // Both changed the same lines. Take in everything that overlaps.
      const start = Math.min(my.start, their.start);
      let end = Math.max(my.end, their.end);
      const region = { my: [myChanges.shift()], their: [theirChanges.shift()] };
      for (;;) {
        const [list, into] = myChanges[0]?.start < end ? [myChanges, region.my]
          : theirChanges[0]?.start < end ? [theirChanges, region.their] : [];
        if (!list) break;
        end = Math.max(end, list[0].end);
        into.push(list.shift());
      }
      const baseLines = lines.slice(start, end);
      const myLines = apply(region.my, start, end);
      const theirLines = apply(region.their, start, end);
      merged.push(...lines.slice(at, start));
      at = end;
      if (myLines.length === baseLines.length && theirLines.length === baseLines.length) {
        // Line by line.
        baseLines.forEach((line, n) => {
          merged.push(myLines[n] === line ? theirLines[n] : myLines[n]);
          if (myLines[n] !== line && theirLines[n] !== line && myLines[n] !== theirLines[n]) conflict = true;
        });
      } else {
        merged.push(...myLines);
        if (myLines.join('\n') !== theirLines.join('\n')) {
          // Where both only added lines, both stay.
          if (start === end) merged.push(...theirLines);
          else conflict = true;
        }
      }
    }
  }
  merged.push(...lines.slice(at));
  return { text: merged.join('\n'), conflict };
}

// Merges two versions of a workspace's files ({ path: text }). Without a `base`, theirs is taken. A
// file that one side deleted and the other changed is kept.
function mergeWorkspaceFiles(base, mine, theirs) {
  if (!base) return { files: { ...theirs }, conflict: false };
  const files = {};
  let conflict = false;
  new Set([...Object.keys(theirs), ...Object.keys(mine)]).forEach((path) => {
    let text;
    if (mine[path] === base[path]) {
      text = theirs[path];
    } else if (theirs[path] === base[path] || theirs[path] === undefined) {
      text = mine[path];
    } else if (mine[path] === undefined) {
      text = theirs[path];
    } else {
      const merged = mergeText(base[path] ?? '', mine[path], theirs[path]);
      text = merged.text;
      conflict = conflict || merged.conflict;
    }
    if (text !== undefined) files[path] = text;
  });
  return { files, conflict };
}

// The edits that turn the editor's text into `text`, as Monaco takes them. Editing only the lines that
// differ keeps the cursor in its place, and undo.
function editorEdits(model, text) {
  const oldLines = model.getValue().split('\n');
  return lineChanges(oldLines, text.split('\n')).map(({ start, end, lines }) => {
    if (end < oldLines.length) {
      return {
        range: { startLineNumber: start + 1, startColumn: 1, endLineNumber: end + 1, endColumn: 1 },
        text: lines.map((line) => `${line}\n`).join(''),
      };
    }
    // Up to the end of the text, where the line break to add or remove is the one before.
    const last = { endLineNumber: oldLines.length, endColumn: model.getLineMaxColumn(oldLines.length) };
    if (start === 0) return { range: { startLineNumber: 1, startColumn: 1, ...last }, text: lines.join('\n') };
    return {
      range: { startLineNumber: start, startColumn: model.getLineMaxColumn(start), ...last },
      text: lines.map((line) => `\n${line}`).join(''),
    };
  });
}

if (typeof module !== 'undefined') module.exports = { lineChanges, mergeText, mergeWorkspaceFiles, editorEdits };
