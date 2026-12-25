// Stands in for scripts/dashboard-board.mjs: same commands, state in $STUB_BOARD_FILE.
// It never touches the network or the real board.
import { readFileSync, writeFileSync } from 'node:fs';

const file = process.env.STUB_BOARD_FILE;
if (!file) throw new Error('STUB_BOARD_FILE is not set');
const state = JSON.parse(readFileSync(file, 'utf8'));
const args = process.argv.slice(2).filter((arg) => arg !== '--json');
const [command, ref, value] = args;
const card = state.cards.find((c) => c.id === ref || c.source_id === ref);
const save = () => writeFileSync(file, JSON.stringify(state));

if (command === 'goals') console.log(JSON.stringify(state.goals));
else if (!card) {
  console.error(`Ticket not found: ${ref}`);
  process.exitCode = 1;
} else if (command === 'show') console.log(JSON.stringify(card));
else if (command === 'claim' && card.status !== 'todo') {
  // As the real board: only an unclaimed card can be claimed.
  console.error('Board HTTP 409: not_claimable');
  process.exitCode = 1;
} else {
  state.writes.push([command, card.source_id, value ?? '']);
  if (command === 'link') card.goal_id = value;
  if (command === 'claim') card.status = 'in_progress';
  if (command === 'move') card.status = value;
  if (command === 'done') card.status = 'done';
  save();
}
