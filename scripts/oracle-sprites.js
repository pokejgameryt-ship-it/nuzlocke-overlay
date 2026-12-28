// Reference oracle for resolveSprite: generates src-tauri/tests/fixtures/sprites_oracle.json
// Usage: node scripts/oracle-sprites.js [spritesRoot]
const fs = require('fs');
const os = require('os');
const path = require('path');

console.log = () => {};
console.warn = () => {};
console.error = () => {};
process.env.NUZLOGE_USERDATA = path.join(os.tmpdir(), 'nuzlocke-oracle');

const Scanner = require(path.join(__dirname, '..', 'src', 'sprite-scanner.js'));
const root = process.argv[2] || path.join(process.env.APPDATA || '', 'nuzlocke-overlay', 'Recursos', 'Sprites');
const styles = Scanner.scanSprites(root);

// Species sample: placeholder 0, starters, regional forms, big ids, plus the user's RR team
const species = [0, 1, 6, 19, 25, 94, 150, 254, 321, 376, 612, 658, 764, 898, 1000];
const cases = [];
for (const s of styles) {
  const id = s.id;
  for (const sp of species) {
    cases.push({ styleId: id, stylePath: s.path, species: sp, form: null, shiny: false, gender: null });
  }
  // form / shiny / gender variants
  cases.push({ styleId: id, stylePath: s.path, species: 6, form: 'mega', shiny: false, gender: null });
  cases.push({ styleId: id, stylePath: s.path, species: 6, form: null, shiny: true, gender: null });
  cases.push({ styleId: id, stylePath: s.path, species: 25, form: null, shiny: false, gender: 'female' });
  cases.push({ styleId: id, stylePath: s.path, species: 19, form: 'alola', shiny: false, gender: null });
  cases.push({ styleId: id, stylePath: s.path, species: 351, form: 'sunny', shiny: false, gender: null });
}

const out = cases.map(c => {
  const result = Scanner.resolveSprite(c.stylePath, c.species, {
    form: c.form || undefined,
    shiny: c.shiny,
    gender: c.gender || undefined,
    spritesRoot: root,
    styleId: c.styleId,
  });
  return { ...c, result: result === undefined ? null : result };
});

const outDir = path.join(__dirname, '..', 'src-tauri', 'tests', 'fixtures');
fs.mkdirSync(outDir, { recursive: true });
fs.writeFileSync(path.join(outDir, 'sprites_oracle.json'), JSON.stringify({ root, stylesCount: styles.length, cases: out }));
process.stdout.write('oracle cases: ' + out.length + ' styles: ' + styles.length + '\n');
