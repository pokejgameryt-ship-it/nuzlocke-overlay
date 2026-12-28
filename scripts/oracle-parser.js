// Reference oracle: runs the original JS parser + detector and prints JSON.
// Usage: node scripts/oracle-parser.js <savePath> <gameInfoJson>
// Output: {"detect": <DetectSave.detect result or null>, "native": <SaveParser.parse result>}
const fs = require('fs');
const os = require('os');
const path = require('path');

// Silence logger console output so stdout is pure JSON, and redirect log files to temp.
console.log = () => {};
console.warn = () => {};
console.error = () => {};
process.env.NUZLOGE_USERDATA = path.join(os.tmpdir(), 'nuzlocke-oracle');
process.env.PORTABLE_EXECUTABLE_DIR = process.env.PORTABLE_EXECUTABLE_DIR || '';

const file = process.argv[2];
const rawGameInfo = process.argv[3] || process.env.GAME_INFO || '{}';
const gameInfo = JSON.parse(rawGameInfo);
const SaveParser = require(path.join(__dirname, '..', 'src', 'save-parser.js'));
const DetectSave = require(path.join(__dirname, '..', 'src', 'detect-save.js'));

const buffer = fs.readFileSync(file);
let detect = null;
try { detect = DetectSave.detect(buffer); } catch (e) { detect = { error: e.message }; }
let native = [];
try { native = SaveParser.parse(buffer, gameInfo); } catch (e) { native = [{ error: e.message }]; }

process.stdout.write(JSON.stringify({ detect, native }));
