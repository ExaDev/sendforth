//! Each kind of build with its real tool, up to a program that runs from the file that a release would have.

use crate::Demo;
use std::path::{Path, PathBuf};
use std::process::Command;

const LINUX: &str = "x86_64-unknown-linux-gnu";

/// Commits `files`, plans the first release of `demo`, builds it, and returns the names of what was made.
fn built(demo: &Demo, files: &[(&str, &str)], configuration: &str, target: &str) -> Vec<String> {
    let ignored = "/dist\n/plan.json\n/classes\n/lib\n/zig-out\n.zig-cache\n/target\n";
    demo.commit("feat: start", &[files, &[("sendforth.toml", configuration), (".gitignore", ignored)]].concat());
    demo.git(&["push", "--quiet", "origin", "main"]);
    let plan = demo.plan();
    assert_eq!(plan["jobs"][0]["target"], target);
    demo.ok(&["build", "--plan", "plan.json", "--target", target]);
    let mut made: Vec<String> =
        std::fs::read_dir(demo.path().join("dist")).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    // A tool that names its files itself leaves a record of them, by which the release knows that it has them all.
    made.retain(|name| {
        let is_record = name.ends_with(sendforth_core::build::RECORD);
        assert!(!is_record || ["poetry", "source-rpm"].iter().any(|kind| configuration.contains(kind)), "{name}");
        !is_record
    });
    made.sort();
    made
}

/// What a command prints, on either of its outputs.
fn output(command: &mut Command) -> String {
    let output = command.output().unwrap_or_else(|error| panic!("{command:?}: {error}"));
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{command:?}: {text}");
    text
}

/// Unpacks an archive of the output into a directory of its own, and returns the one directory in it.
fn unpacked(demo: &Demo, archive: &str) -> PathBuf {
    let place = demo.directory.path().join("unpacked");
    std::fs::create_dir(&place).unwrap();
    output(Command::new("tar").arg("-xzf").arg(demo.path().join("dist").join(archive)).arg("-C").arg(&place));
    place.join(archive.strip_suffix(".tar.gz").unwrap())
}

fn runs(program: &Path) {
    let text = output(&mut Command::new(program));
    assert!(text.contains("demo runs"), "{text}");
}

#[test]
#[ignore = "needs Bun; CI installs it for this test"]
fn bun_makes_a_program_of_a_script() {
    let demo = Demo::new();
    let script = "const text: string = \"demo runs\";\nconsole.log(text);\n";
    let configuration = format!("[build.demo]\nkind = 'bun'\nentry = 'src/{{name}}.ts'\narguments = ['--minify']\ntargets = ['{LINUX}']\n");
    let made = built(&demo, &[("src/demo.ts", script)], &configuration, LINUX);
    assert_eq!(made, [format!("demo-v0.1.0-{LINUX}.tar.gz")]);
    runs(&unpacked(&demo, &made[0]).join("demo"));
}

#[test]
#[ignore = "needs Deno; CI installs it for this test"]
fn deno_makes_a_program_of_a_script() {
    let demo = Demo::new();
    let configuration = format!("[build.demo]\nkind = 'deno'\ntargets = ['{LINUX}']\n");
    let made = built(&demo, &[("main.ts", "console.log(\"demo runs\" as string);\n")], &configuration, LINUX);
    runs(&unpacked(&demo, &made[0]).join("demo"));
}

#[test]
#[ignore = "needs Zig; CI installs it for this test"]
fn zig_builds_what_its_own_build_file_installs() {
    let demo = Demo::new();
    let target = "x86_64-unknown-linux-musl";
    let build = "const std = @import(\"std\");\npub fn build(b: *std.Build) void {\n    const target = b.standardTargetOptions(.{});\n    const optimize = b.standardOptimizeOption(.{});\n    const root = b.createModule(.{ .root_source_file = b.path(\"src/main.zig\"), .target = target, .optimize = optimize });\n    b.installArtifact(b.addExecutable(.{ .name = \"demo\", .root_module = root }));\n}\n";
    let source = "const std = @import(\"std\");\npub fn main() void {\n    std.debug.print(\"demo runs\\n\", .{});\n}\n";
    let configuration = format!("[build.demo]\nkind = 'zig'\ntargets = ['{target}']\n");
    let made = built(&demo, &[("build.zig", build), ("src/main.zig", source)], &configuration, target);
    let program = unpacked(&demo, &made[0]).join("demo");
    runs(&program);
    // Linked against musl, it needs nothing of the system.
    assert!(output(Command::new("file").arg(&program)).contains("statically linked"));
}

const GO: &[(&str, &str)] = &[
    ("go.mod", "module example.com/demo\n\ngo 1.21\n"),
    ("main.go", "package main\n\nimport (\n\t\"fmt\"\n\t\"os\"\n)\n\nfunc main() {\n\tfmt.Println(\"demo runs\", os.Args[1:])\n}\n"),
];

#[test]
#[ignore = "needs UPX and makeself; CI installs them for this test"]
fn a_program_is_compressed_and_packed_so_that_it_unpacks_itself() {
    let demo = Demo::new();
    let configuration = format!(
        "[build.demo]\nkind = 'go'\ntargets = ['{LINUX}']\nupx = {{level = 1}}\nself_extracting = {{script = 'install.sh', label = 'Demo'}}\n[build.demo.archive]\nfiles = ['LICENSE']\n"
    );
    let files = [GO, &[("install.sh", "#!/bin/sh\ntest -f LICENSE && ./demo \"$1\"\n"), ("LICENSE", "MIT\n")]].concat();
    let made = built(&demo, &files, &configuration, LINUX);
    assert_eq!(made, [format!("demo-v0.1.0-{LINUX}.run"), format!("demo-v0.1.0-{LINUX}.tar.gz")]);
    let program = unpacked(&demo, &made[1]).join("demo");
    runs(&program);
    assert!(output(Command::new("upx").arg("-t").arg(&program)).contains("[OK]"));
    let text = output(Command::new("sh").arg(demo.path().join("dist").join(&made[0])).args(["--quiet", "--nox11", "--", "hello"]));
    assert!(text.contains("demo runs [hello]"), "{text}");
    // A release that is not finished yet waits for every one of these files.
    demo.git(&["reset", "--quiet", "--hard"]);
    demo.step("release");
    let missing = demo.error(&["finalise", "--plan", "plan.json"]);
    assert!(made.iter().all(|name| missing.contains(name)), "{missing}");
}

#[test]
#[ignore = "needs ko and Docker; CI installs ko for this test"]
fn ko_makes_an_image_that_docker_loads() {
    let demo = Demo::new();
    let configuration = format!("[build.demo]\nkind = 'ko'\ntargets = ['{LINUX}']\n");
    let made = built(&demo, GO, &configuration, LINUX);
    assert_eq!(made, [format!("demo-v0.1.0-{LINUX}.tar")]);
    let loaded = output(Command::new("docker").args(["load", "--input"]).arg(demo.path().join("dist").join(&made[0])));
    let image = loaded.lines().find_map(|line| line.strip_prefix("Loaded image: ")).unwrap_or_else(|| panic!("{loaded}"));
    assert!(image.ends_with("demo:0.1.0"), "{image}");
    assert!(output(Command::new("docker").args(["run", "--rm", image])).contains("demo runs"));
}

#[test]
#[ignore = "needs Poetry; CI installs it for this test"]
fn poetry_makes_a_wheel_and_a_source_distribution() {
    let demo = Demo::new();
    let project = "[project]\nname = \"demo\"\nversion = \"1.2.0\"\nrequires-python = \">=3.9\"\n[build-system]\nrequires = [\"poetry-core>=2\"]\nbuild-backend = \"poetry.core.masonry.api\"\n";
    let configuration = format!("[build.demo]\nkind = 'poetry'\ntargets = ['{LINUX}']\n");
    let made = built(&demo, &[("pyproject.toml", project), ("demo/__init__.py", "text = \"demo runs\"\n")], &configuration, LINUX);
    assert_eq!(made, ["demo-1.2.0-py3-none-any.whl", "demo-1.2.0.tar.gz"]);
    let program = "import sys; sys.path.insert(0, sys.argv[1]); import demo; print(demo.text)";
    assert!(output(Command::new("python3").args(["-c", program]).arg(demo.path().join("dist").join(&made[0]))).contains("demo runs"));
}

#[test]
#[ignore = "needs rpmbuild; CI installs it for this test"]
fn a_source_rpm_builds_the_release_again() {
    let demo = Demo::new();
    let spec = "Name: demo\nVersion: 0.0.0\nRelease: 1\nSummary: A demo\nLicense: MIT\nSource0: %{name}-%{version}.tar.gz\nPatch0: more.patch\nBuildArch: noarch\n\n%description\nA demo.\n\n%prep\n%autosetup -p1\n\n%install\nmkdir -p %{buildroot}/usr/share/demo\ncp text %{buildroot}/usr/share/demo/\n\n%files\n/usr/share/demo/text\n";
    let patch = "--- a/text\n+++ b/text\n@@ -1 +1 @@\n-demo\n+demo runs\n";
    let configuration = format!(
        "[packages.demo]\npath = '.'\nversion_files = [{{file = 'packaging/demo.spec', pattern = '(?m)^Version: (?<version>\\S+)'}}]\n[build.demo]\nkind = 'source-rpm'\nentry = 'packaging/demo.spec'\ntargets = ['{LINUX}']\n"
    );
    let made = built(&demo, &[("packaging/demo.spec", spec), ("packaging/more.patch", patch), ("text", "demo\n")], &configuration, LINUX);
    assert_eq!(made, ["demo-0.1.0-1.src.rpm"]);
    let place = demo.directory.path().join("rpm");
    output(
        Command::new("rpmbuild")
            .args(["--rebuild", "--define", &format!("_topdir {}", place.display())])
            .arg(demo.path().join("dist").join(&made[0])),
    );
    let package = place.join("RPMS/noarch/demo-0.1.0-1.noarch.rpm");
    assert!(output(Command::new("rpm").args(["-qlp", "--nosignature"]).arg(package)).contains("/usr/share/demo/text"));
}

const JAVA: &[(&str, &str)] = &[
    ("src/module-info.java", "module demo {\n}\n"),
    (
        "src/demo/Main.java",
        "package demo;\n\npublic class Main {\n    public static void main(String[] arguments) {\n        System.out.println(\"demo runs\");\n    }\n}\n",
    ),
];

/// Commands that compile the modules, and pack them in a jar.
const COMPILE: &str = "run = ['\"$JAVA_HOME/bin/javac\" -d classes src/module-info.java src/demo/Main.java', 'mkdir -p lib', '\"$JAVA_HOME/bin/jar\" --create --file lib/demo.jar --main-class demo.Main -C classes .']\n";

fn java() -> Demo {
    let mut demo = Demo::new();
    let home = std::env::var("JAVA_HOME_21_X64").or_else(|_| std::env::var("JAVA_HOME")).unwrap();
    demo.environment.push(("JAVA_HOME", home));
    demo
}

#[test]
#[ignore = "needs a JDK, which the runners of Linux have"]
fn jlink_makes_a_runtime_with_the_application_in_it() {
    let demo = java();
    let configuration = format!(
        "[build.demo]\nkind = 'jlink'\n{COMPILE}targets = ['{LINUX}']\njvm = {{module = 'demo', main_class = 'demo.Main', module_path = ['classes']}}\n"
    );
    let made = built(&demo, JAVA, &configuration, LINUX);
    assert_eq!(made, [format!("demo-v0.1.0-{LINUX}.tar.gz")]);
    let place = unpacked(&demo, &made[0]);
    runs(&place.join("bin/demo"));
    // Only what the application needs is there, and links stay links.
    let modules = output(Command::new(place.join("bin/java")).arg("--list-modules"));
    assert!(modules.contains("demo") && !modules.contains("java.desktop"), "{modules}");
}

#[test]
#[ignore = "needs a JDK, which the runners of Linux have"]
fn jpackage_makes_an_application_and_an_installer() {
    let demo = java();
    let configuration = |package: &str| {
        format!(
            "[build.demo]\nkind = 'jpackage'\n{COMPILE}targets = ['{LINUX}']\njvm = {{jar = 'lib/demo.jar', main_class = 'demo.Main', package = '{package}'}}\n"
        )
    };
    let made = built(&demo, JAVA, &configuration("app-image"), LINUX);
    assert_eq!(made, [format!("demo-v0.1.0-{LINUX}.tar.gz")]);
    runs(&unpacked(&demo, &made[0]).join("bin/demo"));

    demo.git(&["reset", "--quiet", "--hard"]);
    let made = built(&demo, &[], &configuration("deb"), LINUX);
    let file = format!("demo-v0.1.0-{LINUX}.deb");
    assert!(made.contains(&file), "{made:?}");
    assert!(output(Command::new("dpkg").arg("--info").arg(demo.path().join("dist").join(file))).contains("Version: 0.1.0"));
}

#[test]
#[ignore = "needs GraalVM; CI installs it for this test"]
fn native_image_makes_a_program_that_needs_no_runtime() {
    let mut demo = java();
    demo.environment.retain(|(name, _)| *name != "JAVA_HOME");
    demo.environment.push(("JAVA_HOME", std::env::var("GRAALVM_HOME").unwrap()));
    let configuration = format!("[build.demo]\nkind = 'native-image'\n{COMPILE}targets = ['{LINUX}']\njvm = {{jar = 'lib/demo.jar'}}\n");
    let made = built(&demo, JAVA, &configuration, LINUX);
    runs(&unpacked(&demo, &made[0]).join("demo"));
}

#[test]
fn a_kind_that_cannot_build_for_a_target_says_why() {
    let demo = Demo::new();
    let configuration = "[build.demo]\nkind = 'bun'\ntargets = ['universal-apple-darwin']\n[build.other]\nkind = 'deno'\npackage = 'demo'\ntargets = ['x86_64-unknown-linux-musl']\n[build.tagged]\nkind = 'zig'\npackage = 'demo'\nfeatures = ['x']\ntargets = ['x86_64-unknown-linux-musl']\n";
    demo.commit("feat: start", &[("index.ts", ""), ("sendforth.toml", configuration), (".gitignore", "/plan.json\n/dist\n")]);
    demo.git(&["push", "--quiet", "origin", "main"]);
    demo.plan();
    for (build, target, reason) in [
        ("demo", "universal-apple-darwin", "cannot be a universal binary"),
        ("other", "x86_64-unknown-linux-musl", "Deno has no runtime for musl"),
        ("tagged", "x86_64-unknown-linux-musl", "have `features`"),
    ] {
        let error = demo.error(&["build", "--plan", "plan.json", "--build", build, "--target", target]);
        assert!(error.contains(reason), "{error}");
    }
}
