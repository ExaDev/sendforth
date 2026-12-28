//! Installers for macOS and Windows, installed on those systems.

use crate::Demo;

/// A demo whose programs are for macOS, with these settings.
fn mac(settings: &str) -> Demo {
    Demo::released(&format!("[build.demo]\ntargets = ['aarch64-apple-darwin']\n[build.demo.macos]\n{settings}"))
}

#[test]
fn a_check_finds_what_would_stop_an_installer_and_names_the_secrets_that_it_needs() {
    let demo = mac("formats = ['pkg']\n");
    let output = demo.run(&["check"]);
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(!output.status.success() && text.contains("build.demo: a `pkg` needs `macos.identifier`"), "{text}");
    let demo = mac("formats = ['pkg']\nidentifier = 'com.example.demo'\nsignature = 'developer-id'\nnotarise = true\n");
    let text = demo.ok(&["check"]);
    assert!(text.contains("needs APPLE_CERTIFICATE_P12, APPLE_CERTIFICATE_PASSWORD, APPLE_NOTARY_KEY"), "{text}");
}

#[test]
fn a_secret_that_is_missing_stops_a_build_before_it_compiles() {
    for (settings, secret) in [
        ("signature = 'developer-id'\nnotarise = true\n", "APPLE_NOTARY_KEY_ID, APPLE_NOTARY_ISSUER_ID"),
        ("signature = 'developer-id'\n", "APPLE_CERTIFICATE_PASSWORD"),
    ] {
        let mut demo = mac(settings);
        demo.environment.push(("APPLE_NOTARY_KEY", "bm90IGEga2V5".to_owned()));
        demo.environment.push(("APPLE_CERTIFICATE_P12", "bm90IGEgY2VydGlmaWNhdGU=".to_owned()));
        demo.plan();
        let error = demo.error(&["build", "--plan", "plan.json", "--target", "aarch64-apple-darwin"]);
        assert!(error.contains(&format!("needs {secret},")) && !error.contains("bm90"), "{error}");
        assert!(!demo.path().join("dist").exists() && !demo.path().join("target").exists());
        assert_eq!(demo.git(&["status", "--porcelain"]), "");
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use crate::{host, run};
    use base64::Engine as _;
    use std::path::Path;
    use std::process::Command;

    const PASSWORD: &str = "p \"q\\ x";

    /// A certificate that signs itself, in the form that Apple's tools export one, and its public part.
    fn certificate(directory: &Path, name: &str, purpose: &str) -> (String, String) {
        let file = |extension: &str| directory.join(format!("{}.{extension}", name.replace([' ', ':'], ""))).display().to_string();
        let settings = format!(
            "[req]\ndistinguished_name=dn\nx509_extensions=v3\nprompt=no\n[dn]\nCN={name}: Test (TEAMTEST00)\nOU=TEAMTEST00\n[v3]\nbasicConstraints=critical,CA:false\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=critical,{purpose}\n"
        );
        std::fs::write(file("cnf"), settings).unwrap();
        let openssl = |arguments: &[&str]| run(Command::new("/usr/bin/openssl").args(arguments));
        openssl(&[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "2",
            "-keyout",
            &file("key"),
            "-out",
            &file("crt"),
            "-config",
            &file("cnf"),
        ]);
        openssl(&[
            "pkcs12",
            "-export",
            "-inkey",
            &file("key"),
            "-in",
            &file("crt"),
            "-out",
            &file("p12"),
            "-passout",
            &format!("pass:{PASSWORD}"),
        ]);
        (base64::engine::general_purpose::STANDARD.encode(std::fs::read(file("p12")).unwrap()), file("crt"))
    }

    fn sign(demo: &mut Demo) {
        let directory = demo.directory.path().to_owned();
        let (application, _) = certificate(&directory, "Developer ID Application", "codeSigning");
        let (installer, public) = certificate(&directory, "Developer ID Installer", "1.2.840.113635.100.4.13");
        // Apple's certificates are trusted on every Mac, and this one has to be.
        run(Command::new("sudo").args([
            "security",
            "add-trusted-cert",
            "-d",
            "-r",
            "trustRoot",
            "-k",
            "/Library/Keychains/System.keychain",
            &public,
        ]));
        demo.environment.extend([
            ("APPLE_CERTIFICATE_P12", application),
            ("APPLE_CERTIFICATE_PASSWORD", PASSWORD.to_owned()),
            ("APPLE_INSTALLER_CERTIFICATE_P12", installer),
            ("APPLE_INSTALLER_CERTIFICATE_PASSWORD", PASSWORD.to_owned()),
        ]);
    }

    const ENTITLEMENTS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>com.apple.security.virtualization</key><true/></dict></plist>\n";

    #[test]
    fn a_program_is_signed_with_its_entitlements_and_without_a_certificate() {
        let demo = Demo::released(&format!(
            "[build.demo]\ntargets = ['{}']\n[build.demo.archive]\nformat = 'none'\n[build.demo.macos]\nsignature = 'ad-hoc'\nentitlements = {{demo = 'demo.plist'}}\n",
            host()
        ));
        demo.commit("fix: entitle", &[("demo.plist", ENTITLEMENTS)]);
        demo.git(&["push", "--quiet", "origin", "main"]);
        demo.plan();
        demo.ok(&["build", "--plan", "plan.json", "--target", &host()]);
        let program = demo.path().join(format!("dist/demo-v1.3.0-{}", host()));
        run(Command::new("codesign").args(["--verify", "--strict"]).arg(&program));
        assert!(
            run(Command::new("codesign").args(["-d", "--entitlements", "-", "--xml"]).arg(&program))
                .contains("com.apple.security.virtualization")
        );
    }

    #[test]
    #[ignore = "installs a package and trusts a certificate, which only a CI runner should do"]
    fn a_mac_installs_the_signed_package_and_opens_the_signed_image() {
        let target = host();
        let mut demo = Demo::released(&format!(
            "[build.demo]\ntargets = ['{target}']\n[build.demo.archive]\nfiles = ['LICENSE']\n[build.demo.macos]\nformats = ['pkg', 'dmg']\nidentifier = 'com.example.sendforth-demo'\nsignature = 'developer-id'\npost_install = 'after.sh'\nfiles = [{{source = 'LICENSE', destination = '/usr/local/share/sendforth-demo/LICENSE'}}]\n"
        ));
        demo.commit("fix: tell", &[("after.sh", "#!/bin/sh\necho done > /usr/local/share/sendforth-demo/after\n")]);
        demo.git(&["push", "--quiet", "origin", "main"]);
        sign(&mut demo);
        demo.plan();
        let keychains = || run(Command::new("security").args(["list-keychains", "-d", "user"]));
        let before = keychains();
        demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
        assert_eq!(before, keychains());

        let file = |extension: &str| demo.path().join(format!("dist/demo-v1.3.0-{target}.{extension}"));
        assert!(
            run(Command::new("pkgutil").arg("--check-signature").arg(file("pkg"))).contains("Developer ID Installer: Test (TEAMTEST00)")
        );
        run(Command::new("sudo").args(["installer", "-target", "/", "-pkg"]).arg(file("pkg")));
        assert_eq!(run(&mut Command::new("/usr/local/bin/demo")), "demo 1.3.0");
        assert!(run(Command::new("pkgutil").args(["--pkg-info", "com.example.sendforth-demo"])).contains("version: 1.3.0"));
        assert_eq!(std::fs::read_to_string("/usr/local/share/sendforth-demo/after").unwrap(), "done\n");
        assert_eq!(std::fs::read_to_string("/usr/local/share/sendforth-demo/LICENSE").unwrap(), "MIT\n");

        run(Command::new("codesign").args(["--verify", "--strict"]).arg(file("dmg")));
        let mount = demo.directory.path().join("mounted");
        run(Command::new("hdiutil").args(["attach", "-nobrowse", "-readonly", "-mountpoint"]).arg(&mount).arg(file("dmg")));
        let details = Command::new("codesign").arg("-dvv").arg(mount.join("demo")).output().unwrap();
        let details = String::from_utf8(details.stderr).unwrap();
        assert!(details.contains("Authority=Developer ID Application: Test") && details.contains("(runtime)"), "{details}");
        assert_eq!(run(&mut Command::new(mount.join("demo"))), "demo 1.3.0");
        assert!(mount.join("LICENSE").is_file());
        run(Command::new("hdiutil").arg("detach").arg(&mount));
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use crate::{host, run};
    use std::process::Command;

    fn powershell(script: &str) -> String {
        // PowerShell 7 sets the variable, and this older one then loads modules that it cannot use.
        run(Command::new("powershell").env_remove("PSModulePath").args(["-NoProfile", "-NonInteractive", "-Command", script]))
    }

    /// Runs Windows Installer, which returns before it is done unless something waits for it.
    fn msiexec(action: &str, file: &std::path::Path) {
        let status = Command::new("msiexec").arg(action).arg(file).args(["/qn", "/norestart"]).status().unwrap();
        assert!(status.success(), "msiexec {action}: {status}");
    }

    #[test]
    #[ignore = "needs the WiX Toolset; CI installs it for this test"]
    fn windows_installs_the_signed_installer_and_an_upgrade_replaces_it() {
        powershell(
            "New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Sendforth Test' -CertStoreLocation Cert:\\CurrentUser\\My | Out-Null",
        );
        let script = "$certificate = Get-ChildItem Cert:\\CurrentUser\\My -CodeSigningCert | Where-Object Subject -eq 'CN=Sendforth Test' | Select-Object -First 1\nSet-AuthenticodeSignature -FilePath $env:SENDFORTH_FILE -Certificate $certificate | Out-Null\n";
        let target = host();
        let demo = Demo::released(&format!(
            "[build.demo]\ntargets = ['{target}']\n[build.demo.windows]\nsign = ['powershell -NoProfile -ExecutionPolicy Bypass -File sign.ps1']\n[build.demo.windows.msi]\nupgrade_code = '6f1f3c3e-8d0a-4d2a-9d3b-5a9a1c4d7e2f'\nmanufacturer = 'Example'\nname = 'Sendforth Demo'\nfiles = ['LICENSE']\n"
        ));
        demo.commit("fix: sign", &[("sign.ps1", script)]);
        demo.git(&["push", "--quiet", "origin", "main"]);
        let place = std::path::PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join("Sendforth Demo");
        let mut last = std::path::PathBuf::new();
        for version in ["1.3.0", "1.4.0"] {
            demo.plan();
            demo.ok(&["build", "--plan", "plan.json", "--target", &target]);
            demo.git(&["reset", "--quiet", "--hard"]);
            // Windows Installer does not take a path with `/` in it.
            last = demo.path().join("dist").join(format!("demo-v{version}-{target}.msi"));
            msiexec("/i", &last);
            assert_eq!(run(&mut Command::new(place.join("demo.exe"))), format!("demo {version}"));
            for file in [last.clone(), place.join("demo.exe")] {
                let signer = powershell(&format!("(Get-AuthenticodeSignature '{}').SignerCertificate.Subject", file.display()));
                assert_eq!(signer, "CN=Sendforth Test", "{}", file.display());
            }
            demo.git(&["tag", &format!("v{version}")]);
            demo.commit("feat: more", &[("src/more.rs", version)]);
            demo.git(&["push", "--quiet", "origin", "main", "--tags"]);
        }
        assert!(place.join("LICENSE").is_file());
        assert!(powershell("[Environment]::GetEnvironmentVariable('PATH', 'Machine')").contains("\\Sendforth Demo\\"));
        let installed = "(Get-ItemProperty HKLM:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\* | Where-Object DisplayName -eq 'Sendforth Demo').DisplayVersion";
        assert_eq!(powershell(installed), "1.4.0");
        msiexec("/x", &last);
        assert!(!place.exists());
    }
}
