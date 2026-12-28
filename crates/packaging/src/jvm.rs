//! What the jar holds besides the bindings: a Gradle plugin, a Maven plugin and the descriptions that those tools read.

use crate::code::{Class, Expression, Field, Function, Parameter, Statement, Type, bind, java, name, pascal, text};
use crate::release::Release;
use anyhow::Result;
use sendforth::operation::ALL;
use serde::Serialize;

/// The Maven group.
pub const GROUP: &str = "io.exadev";
/// The name in the group.
pub const ARTIFACT: &str = "sendforth";
/// The package of the Java bindings, and the id of the Gradle plugin.
const PACKAGE: &str = "io.exadev.sendforth";
/// The version of Java that the jar runs on, which is the oldest that Gradle runs on. `boltffi.toml` names it too.
pub const JAVA_VERSION: &str = "17";

const GRADLE_PACKAGE: &str = "io.exadev.sendforth.gradle";
const MAVEN_PACKAGE: &str = "io.exadev.sendforth.maven";
/// What the arguments of a task or goal are.
const ARGUMENTS: &str = "The arguments of the operation, as on sendforth's command line.";

/// A description that starts with an XML declaration.
fn document(root: &impl Serialize) -> Result<String> {
    let mut text = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let mut writer = quick_xml::se::Serializer::new(&mut text);
    writer.indent(' ', 2);
    root.serialize(writer)?;
    text.push('\n');
    Ok(text)
}

fn string_list() -> Type {
    Type::List(Box::new(Type::Text))
}

/// Adds the arguments to the command line.
fn add_all(arguments: Expression) -> Statement {
    Statement::Do(name("line").send("addAll", [arguments]))
}

/// The steps that start a command line: the directory and the operation.
fn line(directory: Expression, operation: Expression) -> Vec<Statement> {
    let list = Type::Of(Box::new(Type::From("java.util", "ArrayList")), Box::new(Type::Text));
    let add = |value: Expression| Statement::Do(name("line").send("add", [value]));
    vec![bind(&["line"], Expression::New(list, Vec::new())), add(text("--directory")), add(directory.send("getPath", [])), add(operation)]
}

/// Runs the command line.
fn run() -> Expression {
    Expression::From(PACKAGE, "Sendforth").send("command", [name("line")])
}

/// The Gradle plugin and its task.
fn gradle() -> [Class; 2] {
    let api = |name: &'static str| Expression::From("org.gradle.api.tasks", name);
    let value = |about: &str, getter: &str, notes: Vec<Expression>, kind: Type| Function {
        about: about.to_owned(),
        annotations: notes,
        name: getter.to_owned(),
        result: Some(kind),
        ..Function::default()
    };
    let of = |kind: Type| Type::Of(Box::new(kind), Box::new(Type::Text));
    let get = |getter: &str| name(getter).call([]).send("get", []);
    let option = Expression::From("org.gradle.api.tasks.options", "Option")
        .call([text("arguments").named("option"), text(ARGUMENTS).named("description")]);
    let mut steps = line(get("getDirectory").send("getAsFile", []), get("getOperation"));
    steps.push(add_all(get("getArguments")));
    steps.push(Statement::Do(name("getLogger").call([]).send("quiet", [run()])));
    let task = Class {
        about: "Runs one operation of sendforth.".to_owned(),
        name: "SendforthTask".to_owned(),
        base: Some(Expression::From("org.gradle.api", "DefaultTask")),
        partial: true,
        methods: vec![
            value(
                "The directory to run in.",
                "getDirectory",
                vec![api("Internal")],
                Type::From("org.gradle.api.file", "DirectoryProperty"),
            ),
            value("The name of the operation.", "getOperation", vec![api("Input")], of(Type::From("org.gradle.api.provider", "Property"))),
            value(ARGUMENTS, "getArguments", vec![api("Input"), option], of(Type::From("org.gradle.api.provider", "ListProperty"))),
            Function {
                about: "Runs the operation and shows what it prints.".to_owned(),
                annotations: vec![api("TaskAction")],
                name: "run".to_owned(),
                fails: true,
                body: Some(steps),
                ..Function::default()
            },
        ],
        ..Class::default()
    };
    let register = ALL.iter().map(|operation| {
        let task = |getter: &str, value: Expression| Statement::Do(name("task").send(getter, []).send("set", [value]));
        let configure = vec![
            Statement::Do(name("task").send("setGroup", [text("release")])),
            Statement::Do(name("task").send("setDescription", [text(operation.about)])),
            task("getDirectory", name("project").send("getRootDir", [])),
            task("getOperation", text(operation.name)),
        ];
        Statement::Do(name("project").send("getTasks", []).send(
            "register",
            [
                text(format!("sendforth{}", pascal(operation.name))),
                Expression::Type(Type::Own("SendforthTask".to_owned())),
                Expression::Function(vec!["task".to_owned()], configure),
            ],
        ))
    });
    let project = Type::From("org.gradle.api", "Project");
    let plugin = Class {
        about: "Adds a task for each operation of sendforth.".to_owned(),
        name: "SendforthPlugin".to_owned(),
        interfaces: vec![Type::Of(Box::new(Type::From("org.gradle.api", "Plugin")), Box::new(project.clone()))],
        methods: vec![Function {
            annotations: vec![Expression::From("java.lang", "Override")],
            name: "apply".to_owned(),
            parameters: vec![Parameter::new("project", project)],
            body: Some(register.collect()),
            ..Function::default()
        }],
        ..Class::default()
    };
    [plugin, task]
}

/// The class behind every goal of the Maven plugin. The descriptor says which operation a goal is.
fn maven() -> Class {
    let field =
        |name: &str, about: &str, kind: Type| Field { about: about.to_owned(), name: name.to_owned(), kind, key: None, optional: false };
    let mut steps = line(name("directory"), name("operation"));
    // Maven leaves the field as it is when nobody gives arguments.
    steps.push(Statement::If(name("arguments").differs(Expression::Nothing), vec![add_all(name("arguments"))]));
    steps.push(Statement::Do(name("getLog").call([]).send("info", [run()])));
    let failure = Type::From("org.apache.maven.plugin", "MojoFailureException");
    let failed = Expression::New(
        failure.clone(),
        vec![("message".to_owned(), name("error").send("getMessage", [])), ("cause".to_owned(), name("error"))],
    );
    Class {
        about: "Runs one operation of sendforth.".to_owned(),
        name: "SendforthMojo".to_owned(),
        base: Some(Expression::From("org.apache.maven.plugin", "AbstractMojo")),
        fields: vec![
            field("operation", "The name of the operation.", Type::Text),
            field("arguments", ARGUMENTS, string_list()),
            field("directory", "The directory to run in.", Type::From("java.io", "File")),
        ],
        methods: vec![Function {
            annotations: vec![Expression::From("java.lang", "Override")],
            name: "execute".to_owned(),
            fails: true,
            failure: Some(failure),
            body: Some(vec![Statement::Rescue(
                steps,
                Type::From("java.lang", "Exception"),
                "error".to_owned(),
                vec![Statement::Fail(failed)],
            )]),
            ..Function::default()
        }],
        ..Class::default()
    }
}

/// The sources of the plugins, by path below a source directory.
#[must_use]
pub fn sources() -> Vec<(String, String)> {
    let [plugin, task] = gradle();
    [(GRADLE_PACKAGE, plugin), (GRADLE_PACKAGE, task), (MAVEN_PACKAGE, maven())]
        .into_iter()
        .map(|(package, class)| (format!("{}/{}.java", package.replace('.', "/"), class.name), java::print(package, &class)))
        .collect()
}

/// The description that Maven Central and a build read.
#[derive(Serialize)]
#[serde(rename = "project", rename_all = "camelCase")]
struct Project<'a> {
    #[serde(rename = "@xmlns")]
    namespace: &'static str,
    model_version: &'static str,
    group_id: &'static str,
    artifact_id: &'static str,
    version: String,
    name: &'static str,
    description: &'static str,
    url: &'a str,
    licenses: Licenses,
    developers: Developers,
    scm: Scm<'a>,
}

#[derive(Serialize)]
struct Licenses {
    license: License,
}

#[derive(Serialize)]
struct License {
    name: &'static str,
    url: &'static str,
}

#[derive(Serialize)]
struct Developers {
    developer: Developer,
}

#[derive(Serialize)]
struct Developer {
    organization: &'static str,
}

#[derive(Serialize)]
struct Scm<'a> {
    url: &'a str,
    tag: &'a str,
}

/// The jar's `pom.xml`.
///
/// # Errors
///
/// Fails when the description cannot be written as XML.
pub fn project(release: &Release) -> Result<String> {
    document(&Project {
        namespace: "http://maven.apache.org/POM/4.0.0",
        model_version: "4.0.0",
        group_id: GROUP,
        artifact_id: ARTIFACT,
        version: release.version.to_string(),
        name: ARTIFACT,
        description: crate::DESCRIPTION,
        url: &release.url,
        licenses: Licenses { license: License { name: "MIT", url: "https://opensource.org/license/mit" } },
        developers: Developers { developer: Developer { organization: "ExaDev" } },
        scm: Scm { url: &release.url, tag: &release.tag },
    })
}

/// The descriptor of the Maven plugin.
#[derive(Serialize)]
#[serde(rename = "plugin", rename_all = "camelCase")]
struct Descriptor {
    name: &'static str,
    description: &'static str,
    group_id: &'static str,
    artifact_id: &'static str,
    version: String,
    goal_prefix: &'static str,
    isolated_realm: bool,
    inherited_by_default: bool,
    mojos: Mojos,
}

#[derive(Serialize)]
struct Mojos {
    mojo: Vec<Mojo>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Mojo {
    goal: &'static str,
    description: &'static str,
    /// Whether it runs once for a build of several modules, and not for each.
    aggregator: bool,
    requires_project: bool,
    requires_online: bool,
    implementation: String,
    language: &'static str,
    instantiation_strategy: &'static str,
    execution_strategy: &'static str,
    thread_safe: bool,
    parameters: Parameters,
    configuration: Configuration,
}

#[derive(Serialize)]
struct Parameters {
    parameter: Vec<GoalParameter>,
}

#[derive(Serialize)]
struct GoalParameter {
    name: &'static str,
    r#type: &'static str,
    required: bool,
    editable: bool,
    description: &'static str,
}

#[derive(Serialize)]
struct Configuration {
    operation: Setting,
    arguments: Setting,
    directory: Setting,
}

#[derive(Serialize)]
struct Setting {
    #[serde(rename = "@implementation")]
    implementation: &'static str,
    #[serde(rename = "@default-value", skip_serializing_if = "Option::is_none")]
    default: Option<&'static str>,
    #[serde(rename = "$text", skip_serializing_if = "Option::is_none")]
    property: Option<&'static str>,
}

/// The files that Gradle, Maven and Maven Central read in the jar, by path.
///
/// # Errors
///
/// Fails when a description cannot be written as XML.
pub fn descriptions(release: &Release) -> Result<Vec<(String, String)>> {
    let mojo = |operation: &'static sendforth::operation::Definition| {
        let parameter = |name, kind, editable, description| GoalParameter { name, r#type: kind, required: false, editable, description };
        Mojo {
            goal: operation.name,
            description: operation.about,
            aggregator: true,
            requires_project: false,
            requires_online: false,
            implementation: format!("{MAVEN_PACKAGE}.SendforthMojo"),
            language: "java",
            instantiation_strategy: "per-lookup",
            execution_strategy: "once-per-session",
            thread_safe: false,
            parameters: Parameters {
                parameter: vec![
                    parameter("operation", "java.lang.String", false, "The operation that this goal runs."),
                    parameter("arguments", "java.util.List", true, ARGUMENTS),
                    parameter("directory", "java.io.File", true, "The directory to run in."),
                ],
            },
            configuration: Configuration {
                operation: Setting { implementation: "java.lang.String", default: Some(operation.name), property: None },
                arguments: Setting { implementation: "java.util.List", default: None, property: Some("${sendforth.arguments}") },
                directory: Setting {
                    implementation: "java.io.File",
                    default: Some("${session.executionRootDirectory}"),
                    property: Some("${sendforth.directory}"),
                },
            },
        }
    };
    let descriptor = Descriptor {
        name: ARTIFACT,
        description: crate::DESCRIPTION,
        group_id: GROUP,
        artifact_id: ARTIFACT,
        version: release.version.to_string(),
        goal_prefix: ARTIFACT,
        isolated_realm: false,
        inherited_by_default: true,
        mojos: Mojos { mojo: ALL.iter().map(mojo).collect() },
    };
    let properties = format!("groupId={GROUP}\nartifactId={ARTIFACT}\nversion={}\n", release.version);
    Ok(vec![
        ("META-INF/MANIFEST.MF".to_owned(), "Manifest-Version: 1.0\r\nMulti-Release: false\r\n\r\n".to_owned()),
        (format!("META-INF/gradle-plugins/{PACKAGE}.properties"), format!("implementation-class={GRADLE_PACKAGE}.SendforthPlugin\n")),
        ("META-INF/maven/plugin.xml".to_owned(), document(&descriptor)?),
        (format!("META-INF/maven/{GROUP}/{ARTIFACT}/pom.xml"), project(release)?),
        (format!("META-INF/maven/{GROUP}/{ARTIFACT}/pom.properties"), properties),
    ])
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed step in a fixture is a failed test")]

    use super::*;

    #[test]
    fn every_operation_is_a_task_and_a_goal() {
        let release = Release {
            version: semver::Version::new(1, 2, 3),
            tag: "v1.2.3".to_owned(),
            url: "https://github.com/o/r".to_owned(),
            targets: Vec::new(),
        };
        let descriptions = descriptions(&release).unwrap();
        let held = |path: &str| descriptions.iter().find(|(name, _)| name.ends_with(path)).map(|(_, content)| content.clone()).unwrap();
        let (goals, sources) = (held("plugin.xml"), sources());
        for operation in ALL {
            assert!(goals.contains(&format!("<goal>{}</goal>", operation.name)), "{goals}");
            assert!(sources.iter().any(|(_, source)| source.contains(&format!("\"sendforth{}\"", pascal(operation.name)))));
        }
        assert!(goals.contains("<arguments implementation=\"java.util.List\">${sendforth.arguments}</arguments>"), "{goals}");
        assert!(held("pom.xml").contains("<version>1.2.3</version>"));
    }
}
