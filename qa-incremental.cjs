const fs = require("node:fs");
const base = "target/qa-incremental";

// Never reuse or empty an existing fixture.
fs.mkdirSync("target", { recursive: true });
fs.mkdirSync(base);
fs.mkdirSync(base + "/src");
fs.mkdirSync(base + "/dst");
const start = Date.now();
const data = Buffer.alloc(1024, 88);
for (let d = 0; d < 100; d++) {
  const dir = base + "/src/" + d;
  fs.mkdirSync(dir);
  for (let j = 0; j < 1000; j++) {
    const i = d * 1000 + j;
    data.writeUInt32LE(i);
    fs.writeFileSync(dir + "/IMG_" + i + (i % 5 ? ".jpg" : ".mp4"), data, { flag: "wx" });
  }
  if (d % 10 === 9) console.log((d + 1) * 1000, (Date.now() - start) / 1000);
}
