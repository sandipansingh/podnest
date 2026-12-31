// Copies something and shows on the button whether it worked.
const timers = new WeakMap<HTMLElement, number>();

export async function copy(button: HTMLElement, text: () => string | Promise<string>, say: (result: 'yes' | 'no' | undefined) => void) {
  let done: 'yes' | 'no' = 'yes';
  try {
    await navigator.clipboard.writeText(await text());
  } catch {
    done = 'no';
  }
  clearTimeout(timers.get(button));
  button.dataset.done = done;
  say(done);
  timers.set(button, window.setTimeout(() => {
    delete button.dataset.done;
    say(undefined);
  }, 2000));
}
