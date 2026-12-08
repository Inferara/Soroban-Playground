// Turns files from somewhere else (uploaded, or from a link) into a workspace.

// The text of a file, or null if it isn't a text file.
function textFromBytes(bytes) {
  if (bytes.includes(0)) return null;
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    return null;
  }
}

// What to tell the user about files that weren't added because they aren't text.
function skippedFilesMessage(paths) {
  if (!paths.length) return '';
  const hint = paths.some((path) => /\.zip$/i.test(path)) ? ' Use "Upload ZIP" for a ZIP file.' : '';
  return paths.length === 1
    ? `${paths[0]} isn't a text file, so it wasn't added.${hint}`
    : `${paths.length} files aren't text files, so they weren't added: ${paths.slice(0, 3).join(', ')}${paths.length > 3 ? '…' : ''}.${hint}`;
}

// A workspace name for a file or folder: `increment/src/lib.rs` is "increment".
function nameForImportedPath(path) {
  const parts = String(path || '').split('/').filter(Boolean);
  while (parts.length) {
    const name = parts.pop().replace(/\.rs$/, '');
    if (!['src', 'lib', 'main', 'mod', 'contract', 'contracts', 'raw'].includes(name)) return name;
  }
  return '';
}

// The same for the address of a file.
function nameForImportedUrl(url) {
  let parsed, path;
  try {
    parsed = new URL(url);
    path = decodeURIComponent(parsed.pathname);
  } catch {
    return '';
  }
  if (parsed.hostname === 'gist.githubusercontent.com') {
    const [, , , , file] = path.split('/').filter(Boolean);
    return nameForImportedPath(file);
  }
  if (parsed.hostname === 'raw.githubusercontent.com') {
    const [, repo, ...rest] = path.split('/').filter(Boolean);
    return nameForImportedPath(rest.slice(rest[0] === 'refs' ? 3 : 1).join('/')) || repo || '';
  }
  return nameForImportedPath(path);
}

// The modules a Rust file keeps in files of their own (`mod test;`).
function modulesOfRustFile(code) {
  return Array.from(String(code).matchAll(/^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?mod[ \t]+(\w+)[ \t]*;/gm), (match) => match[1]);
}

// Files without a Cargo.toml, made into a project with the template's. `mainPath` is the Rust file
// to make src/lib.rs if there is none.
function projectFromImportedFiles(imported, template, mainPath) {
  if (imported['Cargo.toml']) return imported;
  if (!Object.keys(imported).some((path) => path.endsWith('.rs'))) return { ...template, ...imported };

  const hasSrc = Object.keys(imported).some((path) => path.startsWith('src/'));
  const project = { 'Cargo.toml': template['Cargo.toml'] };
  Object.entries(imported).forEach(([path, content]) => {
    project[!hasSrc && path.endsWith('.rs') ? `src/${path}` : path] = content;
  });
  const main = hasSrc ? mainPath : `src/${mainPath}`;
  if (project['src/lib.rs'] === undefined) {
    project['src/lib.rs'] = project[main];
    delete project[main];
  }
  modulesOfRustFile(project['src/lib.rs'])
    .filter((name) => /^tests?$/.test(name))
    .filter((name) => project[`src/${name}.rs`] === undefined && project[`src/${name}/mod.rs`] === undefined)
    .forEach((name) => { project[`src/${name}.rs`] = '// The tests were not part of the import.\n'; });
  return project;
}

if (typeof module !== 'undefined') {
  module.exports = {
    textFromBytes, skippedFilesMessage, nameForImportedPath, nameForImportedUrl, modulesOfRustFile, projectFromImportedFiles,
  };
}
