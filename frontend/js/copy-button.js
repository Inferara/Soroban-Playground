const COPY_RESULT_MS = 2000;

// A button that copies what `getText` returns at the click, then says for a moment how it went.
function createCopyButton(getText, label) {
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'copy-button';
  const icon = document.createElement('i');
  button.appendChild(icon);
  const show = (iconClass, text) => {
    icon.className = `fas ${iconClass}`;
    button.title = text;
    button.setAttribute('aria-label', text);
  };
  show('fa-copy', label);

  let timer;
  button.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(getText());
      show('fa-check', 'Copied');
    } catch (error) {
      show('fa-xmark', "Couldn't copy. Select the text instead.");
    }
    clearTimeout(timer);
    timer = setTimeout(() => show('fa-copy', label), COPY_RESULT_MS);
  });
  return button;
}

// Every console gets a copy button, in a box around it: consoles scroll, and clear themselves.
function setupConsoleCopyButtons() {
  document.querySelectorAll('.console').forEach((consoleEl) => {
    const box = document.createElement('div');
    box.className = 'console-box';
    consoleEl.replaceWith(box);
    box.append(consoleEl, createCopyButton(() => consoleEl.innerText.trim(), 'Copy the output'));
  });
}

if (typeof module !== 'undefined') {
  module.exports = { createCopyButton, COPY_RESULT_MS };
}
