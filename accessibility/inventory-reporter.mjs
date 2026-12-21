import path from 'node:path';

// The JSON reporter merges projects under a shared spec ID. Use the same
// project-specific TestCase IDs as the evidence reporter during execution.
export default class InventoryReporter {
  onBegin(config, suite) {
    const tests = suite.allTests().map(test => ({
      id: test.id,
      file: path.relative(config.rootDir, test.location.file),
      title: test.titlePath().slice(3).join(' > '),
      project: test.parent.project().name,
    }));
    process.stdout.write(JSON.stringify(tests));
  }

  onError(error) {
    console.error(error.message);
  }
}
