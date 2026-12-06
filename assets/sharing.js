document.querySelectorAll('[data-copy]').forEach((button) => {
  const input = document.getElementById(button.dataset.copy);
  if (!input) return;
  const label = button.textContent;
  let timer;
  input.addEventListener('click', () => input.select());
  button.addEventListener('click', async () => {
    let copied = false;
    if (navigator.clipboard && navigator.clipboard.writeText) {
      try {
        await navigator.clipboard.writeText(input.value);
        copied = true;
      } catch {
        input.select();
      }
    } else {
      input.select();
    }
    clearTimeout(timer);
    button.textContent = copied ? 'Đã sao chép' : 'Hãy sao chép thủ công';
    timer = setTimeout(() => { button.textContent = label; }, 2000);
  });
});

document.querySelectorAll("form[data-confirm]").forEach((form) => {
  form.addEventListener("submit", (event) => {
    if (!window.confirm(form.dataset.confirm)) event.preventDefault();
  });
  form.querySelectorAll("button[type=submit]").forEach((button) => { button.disabled = false; });
});
