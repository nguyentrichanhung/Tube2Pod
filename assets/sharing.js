document.querySelectorAll('[data-copy]').forEach((button) => {
  const input = document.getElementById(button.dataset.copy);
  if (!input) return;
  const label = button.textContent;
  let timer;
  input.addEventListener('click', () => input.select());
  button.addEventListener('click', async () => {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      try {
        await navigator.clipboard.writeText(input.value);
      } catch {
        input.select();
        return;
      }
    } else {
      input.select();
    }
    clearTimeout(timer);
    button.textContent = 'Đã sao chép';
    timer = setTimeout(() => { button.textContent = label; }, 2000);
  });
});
