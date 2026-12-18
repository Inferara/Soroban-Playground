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

// Dotfiles a project keeps in its workspace, for export and publishing. The server leaves them out
// of its jobs and refuses a job with any other name that starts with a dot, so those don't come
// into a workspace. SKIPPED_DOTFILES in src/docker.rs is the same list.
const KEPT_DOTFILES = ['.gitignore', '.gitattributes', '.editorconfig'];

// What keeps `path` out of a workspace: its first file or folder with a name that starts with a
// dot, so `a/.git/config` gives `a/.git/`. '' for a path that may come in. The path is the one in
// the workspace, after a common top folder was removed.
function leftOutPart(path) {
  // A workspace trims its paths, so " .env" would come in as .env.
  const parts = String(path || '').trim().split('/');
  const at = parts.findIndex((part) => part.startsWith('.'));
  if (at === -1) return '';
  const isFile = at === parts.length - 1;
  if (isFile && KEPT_DOTFILES.includes(parts[at])) return '';
  return `${parts.slice(0, at + 1).join('/')}${isFile ? '' : '/'}`;
}

// What to tell the user about them. Nobody misses a .DS_Store.
function leftOutMessage(leftOut) {
  const names = [...new Set(leftOut)].filter((name) => name && !/(^|\/)\.DS_Store$/.test(name)).sort();
  if (!names.length) return '';
  return `Left out: ${names.slice(0, 3).join(', ')}${names.length > 3 ? ` and ${names.length - 3} more` : ''}.`
    + ` Of the names that start with a dot, only ${KEPT_DOTFILES.slice(0, -1).join(', ')} and ${KEPT_DOTFILES.at(-1)} can be used here.`;
}

// The path of a file in a folder the user chose or dropped, with a name for that folder that any
// path may have. The folder itself is stripped from the paths later, so "My project" is fine.
function pathInChosenFolder(path) {
  const [folder, ...rest] = path.split('/');
  return [folder.replace(/[^A-Za-z0-9._-]/g, '-'), ...rest].join('/');
}

// The files of a ZIP (path -> bytes, as fflate gives them) as a workspace, without a common top
// folder. `notText` and `leftOut` are what didn't come along.
function workspaceFilesFromZip(unzipped) {
  const entries = Object.entries(unzipped)
    .map(([path, bytes]) => ({ path: path.replace(/\\/g, '/'), bytes }))
    .filter(({ path }) => path && !path.endsWith('/') && !path.startsWith('__MACOSX') && !/(^|\/)Cargo\.lock$/.test(path))
    .map(({ path, bytes }) => ({ path, content: textFromBytes(bytes) }));

  // A dotfile beside the project's folder doesn't make that folder any less the top one.
  const texts = entries.filter(({ content }) => content !== null).map(({ path }) => path);
  const visible = texts.filter((path) => !path.startsWith('.'));
  const candidates = visible.length ? visible : texts;
  const top = `${(candidates[0] || '').split('/')[0]}/`;
  const root = candidates.length && candidates.every((path) => path.startsWith(top)) ? top : '';

  const files = {};
  const notText = [];
  const leftOut = [];
  entries.forEach(({ path, content }) => {
    const inside = path.startsWith(root);
    const inner = (inside ? path.slice(root.length) : path).trim();
    const part = leftOutPart(inner);
    if (part) leftOut.push(part);
    else if (content === null) notText.push(path);
    // The project's own file wins over one of the same name beside its folder.
    else if (inside || files[inner] === undefined) files[inner] = content;
  });
  return { files, notText, leftOut };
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
    textFromBytes, skippedFilesMessage, KEPT_DOTFILES, leftOutPart, leftOutMessage, pathInChosenFolder, workspaceFilesFromZip, nameForImportedPath, nameForImportedUrl, modulesOfRustFile, projectFromImportedFiles,
  };
}
