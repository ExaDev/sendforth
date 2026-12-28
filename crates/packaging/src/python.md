sendforth is a release tool that needs git and nothing else. It chooses the version from your commits, tags, creates the GitHub release and publishes to package registries. This package calls it from Python.

```python
import sendforth

plan = sendforth.plan(".")
for release in plan.releases:
    print(release.tag)
```

This package has no command. [The documentation](https://github.com/ExaDev/sendforth#readme) says how to install that, and what each operation does.
