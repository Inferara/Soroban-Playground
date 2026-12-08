// Asks the user to confirm something, in the page's own style. Resolves to true only if they press the
// confirm button; Cancel, Escape and anything else are a no.
//
//   title, message   what is about to happen
//   details          [label, value] pairs, shown as a list
//   warning          a line that stands out
//   confirmLabel     what the confirm button says
//   reveal           { buttonLabel, label, value }: a button that adds one more detail
function askToConfirm({ title, message = '', details = [], warning = '', confirmLabel = 'OK', reveal = null }) {
  const dialog = document.createElement('dialog');
  dialog.className = 'confirm-dialog';

  const heading = document.createElement('h2');
  heading.id = 'confirm-dialog-title';
  heading.textContent = title;
  dialog.setAttribute('aria-labelledby', heading.id);
  dialog.appendChild(heading);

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
  const cancel = document.createElement('button');
  cancel.type = 'button';
  cancel.className = 'confirm-dialog-cancel';
  cancel.textContent = 'Cancel';
  const confirm = document.createElement('button');
  confirm.type = 'button';
  confirm.className = 'confirm-dialog-confirm';
  confirm.textContent = confirmLabel;
  if (reveal) {
    const show = document.createElement('button');
    show.type = 'button';
    show.className = 'confirm-dialog-reveal';
    show.textContent = reveal.buttonLabel;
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
