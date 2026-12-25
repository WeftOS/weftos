import { createInterface } from 'node:readline';
import { Writable } from 'node:stream';

/** What the CLI needs from a person. `interactive` means there is a terminal. */
export interface Terminal {
  interactive: boolean;
  print(line: string): void;
  ask(question: string): Promise<string>;
  askSecret(question: string): Promise<string>;
}

function prompt(question: string, hidden: boolean): Promise<string> {
  let muted = false;
  const output = new Writable({
    write(chunk, _encoding, done) {
      if (!muted) process.stdout.write(chunk);
      done();
    },
  });
  const reader = createInterface({ input: process.stdin, output, terminal: true });
  return new Promise((resolve) => {
    reader.question(question, (answer) => {
      reader.close();
      if (hidden) process.stdout.write('\n');
      resolve(answer);
    });
    muted = hidden;
  });
}

export const processTerminal: Terminal = {
  get interactive() {
    return process.stdin.isTTY === true && process.stdout.isTTY === true;
  },
  print: (line) => console.log(line),
  ask: (question) => prompt(question, false),
  askSecret: (question) => prompt(question, true),
};
