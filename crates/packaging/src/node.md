sendforth is a release tool. It chooses the version from your commits, tags, creates the GitHub release and publishes to package registries. This package calls it from Node.js, and needs git.

```js
import { Repository } from "sendforth";

const repository = new Repository({ directory: "." });
const plan = await repository.plan();
for (const release of plan.releases) {
  console.log(release.tag);
}
```

Each operation of the command line is a method that returns a promise. It runs in a worker thread, so it does not block the event loop.

`defineConfig` has your editor check a configuration file:

```js
// sendforth.config.js
import { defineConfig } from "sendforth";

export default defineConfig({ versioning: { types: { docs: "patch" } } });
```

The package runs on Node.js 22 and later, on macOS, on Windows and on Linux with glibc 2.35 or later, each on x64 and Arm. It has no library for Alpine Linux and others with musl. It has no install script.

Where Node.js has the module [`node:ffi`](https://nodejs.org/api/ffi.html), the package loads its library with that, and Node.js prints a warning that the module is experimental. `--no-experimental-ffi` makes it use a Node-API addon, as it does on older versions. With `--permission`, Node.js needs `--allow-worker` and `--allow-addons`.

This package has no command. [The documentation](https://github.com/ExaDev/sendforth#readme) says how to install that, and what each operation does.
