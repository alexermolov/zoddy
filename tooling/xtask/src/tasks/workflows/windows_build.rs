use crate::tasks::workflows::steps::{self, CommonPermissionSets, IfNoFilesFound, named};
use gh_workflow::*;

pub fn windows_build() -> Workflow {
    let job = named::job(
        Job::default()
            .runs_on("windows-2022")
            .add_step(steps::checkout_repo())
            .add_step(setup_rust())
            .add_step(build_release())
            .add_step(upload_executable()),
    );

    named::workflow()
        .with_minimal_permissions()
        .on(Event::default().workflow_dispatch(WorkflowDispatch::default()))
        .add_env(("CARGO_TERM_COLOR", "always"))
        .add_job(job.name, job.job)
}

fn setup_rust() -> Step<Run> {
    named::pwsh(
        r#"
        ./script/install-rustup.ps1
        $cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
        [System.IO.File]::AppendAllText($env:GITHUB_PATH, "$cargoBin`n")
        & "$cargoBin\rustup.exe" toolchain install
        "#,
    )
}

fn build_release() -> Step<Run> {
    named::pwsh(
        r#"
        $vsWhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
        $vsInstallPath = & $vsWhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if (-not $vsInstallPath) {
            throw "Visual Studio C++ build tools were not found"
        }
        $vsDevShell = Join-Path $vsInstallPath "Common7\Tools\Launch-VsDevShell.ps1"
        & $vsDevShell -Arch amd64 -HostArch amd64
        cargo build --locked --release --package zoddy
        "#,
    )
}

fn upload_executable() -> steps::UploadArtifactStep {
    steps::upload_artifact("zoddy-windows-x86_64", "target/release/zoddy.exe")
        .if_no_files_found(IfNoFilesFound::Error)
}
