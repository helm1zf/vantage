const assert = require('node:assert/strict');
const {launch} = require('./harness.js');

async function main() {
  const {b, p, errs} = await launch({
    desktopCsp: true,
    extra: {preview_file: {
      kind: 'image',
      mime: 'image/png',
      data: 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a0uQAAAAASUVORK5CYII=',
    }},
  });
  try {
    assert.ok(await p.evaluate(() => __calls.some(call => call.cmd === 'scan')));
    await p.evaluate(() => {
      const preview = document.createElement('div');
      preview.id = 'fixture-preview';
      document.body.append(preview);
      return showFile('dummy.png', preview.id);
    });
    await p.waitForFunction(() => document.querySelector('#fixture-preview .imgv img')?.naturalWidth > 0);
    assert.deepEqual(errs, []);
    console.log('The desktop policy allows app startup and a local image preview.');
  } finally {
    await b.close();
  }
}

main().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
