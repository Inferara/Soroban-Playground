// Dialogs in the page's own style.

function newDialog(title) {
  const dialog = document.createElement('dialog');
  dialog.className = 'confirm-dialog';
  const heading = document.createElement('h2');
  heading.id = 'confirm-dialog-title';
  heading.textContent = title;
  dialog.setAttribute('aria-labelledby', heading.id);
  dialog.appendChild(heading);
  return dialog;
}

function newDialogButton(className, label) {
  const button = document.createElement('button');
  button.type = 'button';
  button.className = className;
  button.textContent = label;
  return button;
}

// Asks the user to confirm something. Resolves to true only if they press the
// confirm button; Cancel, Escape and anything else are a no.
//
//   title, message   what is about to happen
//   details          [label, value] pairs, shown as a list
//   warning          a line that stands out
//   confirmLabel     what the confirm button says
//   reveal           { buttonLabel, label, value }: a button that adds one more detail
function askToConfirm({ title, message = '', details = [], warning = '', confirmLabel = 'OK', reveal = null }) {
  const dialog = newDialog(title);
  if (warning) {
    const line = document.createElement('p');
    line.className = 'confirm-dialog-warning';
    line.textContent = warning;
    dialog.appendChild(line);
  }
  if (message) {
    const line = document.createElement('p');
    line.textContent = message;
    dialog.appendChild(line);
  }
  const list = document.createElement('dl');
  const addDetail = ([label, value]) => {
    const term = document.createElement('dt');
    term.textContent = label;
    const detail = document.createElement('dd');
    detail.textContent = value;
    list.append(term, detail);
  };
  details.forEach(addDetail);
  if (details.length || reveal) dialog.appendChild(list);

  const buttons = document.createElement('div');
  buttons.className = 'confirm-dialog-buttons';
  const cancel = newDialogButton('confirm-dialog-cancel', 'Cancel');
  const confirm = newDialogButton('confirm-dialog-confirm', confirmLabel);
  if (reveal) {
    const show = newDialogButton('confirm-dialog-reveal', reveal.buttonLabel);
    show.addEventListener('click', () => {
      addDetail([reveal.label, reveal.value]);
      show.remove();
      cancel.focus();
    });
    buttons.append(show);
  }
  buttons.append(cancel, confirm);
  dialog.appendChild(buttons);

  return new Promise((resolve) => {
    let confirmed = false;
    cancel.addEventListener('click', () => dialog.close());
    confirm.addEventListener('click', () => {
      confirmed = true;
      dialog.close();
    });
    dialog.addEventListener('close', () => {
      dialog.remove();
      resolve(confirmed);
    });
    document.body.appendChild(dialog);
    dialog.showModal();
    // A stray Enter must not confirm.
    cancel.focus();
  });
}

// Tells the user something. Resolves when they close it.
function showMessage(title, message = '') {
  const dialog = newDialog(title);
  if (message) {
    const line = document.createElement('p');
    line.textContent = message;
    dialog.appendChild(line);
  }
  const buttons = document.createElement('div');
  buttons.className = 'confirm-dialog-buttons';
  const ok = newDialogButton('confirm-dialog-confirm', 'OK');
  buttons.append(ok);
  dialog.appendChild(buttons);
  return new Promise((resolve) => {
    ok.addEventListener('click', () => dialog.close());
    dialog.addEventListener('close', () => {
      dialog.remove();
      resolve();
    });
    document.body.appendChild(dialog);
    dialog.showModal();
    ok.focus();
  });
}

// Asks the user for a line of text. Resolves to it, trimmed, or to null if they cancel.
//
//   title, label     what is asked for
//   hint             a line under the field
//   value            what the field starts with
//   confirmLabel     what the confirm button says
//   secret           whether to hide what is typed
//   check            (text) => what is wrong with it, or ''. Nothing is returned until it's right.
function askForText({ title, label, hint = '', value = '', confirmLabel = 'OK', secret = false, check = () => '' }) {
  const dialog = newDialog(title);
  const form = document.createElement('form');
  form.noValidate = true;

  const name = document.createElement('label');
  name.htmlFor = 'confirm-dialog-input';
  name.textContent = label;
  const input = document.createElement('input');
  input.id = name.htmlFor;
  input.type = secret ? 'password' : 'text';
  input.autocomplete = 'off';
  input.spellcheck = false;
  input.value = value;
  form.append(name, input);
  if (hint) {
    const line = document.createElement('p');
    line.className = 'confirm-dialog-hint';
    line.textContent = hint;
    form.append(line);
  }
  const problem = document.createElement('p');
  problem.className = 'confirm-dialog-problem';
  problem.setAttribute('role', 'alert');

  const buttons = document.createElement('div');
  buttons.className = 'confirm-dialog-buttons';
  const cancel = newDialogButton('confirm-dialog-cancel', 'Cancel');
  const confirm = newDialogButton('confirm-dialog-confirm', confirmLabel);
  confirm.type = 'submit';
  buttons.append(cancel, confirm);
  form.append(problem, buttons);
  dialog.appendChild(form);

  return new Promise((resolve) => {
    let answer = null;
    cancel.addEventListener('click', () => dialog.close());
    input.addEventListener('input', () => { problem.textContent = ''; });
    form.addEventListener('submit', (event) => {
      event.preventDefault();
      const text = input.value.trim();
      problem.textContent = check(text);
      if (problem.textContent) {
        input.focus();
        return;
      }
      answer = text;
      dialog.close();
    });
    dialog.addEventListener('close', () => {
      dialog.remove();
      resolve(answer);
    });
    document.body.appendChild(dialog);
    dialog.showModal();
    input.focus();
    input.select();
  });
}
