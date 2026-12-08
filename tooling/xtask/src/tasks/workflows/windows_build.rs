use crate::tasks::workflows::steps::{self, CommonPermissionSets, IfNoFilesFound, named};
use gh_workflow::*;

pub fn windows_build() -> Workflow {
    let job = named::job(
        Job::default()
            .runs_on("windows-2022")
            .add_step(steps::checkout_repo())
            .add_step(setup_rust())
            .add_step(bundle_installer())
            .add_step(upload_installer()),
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

fn bundle_installer() -> Step<Run> {
    named::pwsh("script/bundle-windows.ps1 -Architecture x86_64")
}

fn upload_installer() -> steps::UploadArtifactStep {
    steps::upload_artifact("zoddy-windows-x86_64", "target/Zed-x86_64.exe")
        .if_no_files_found(IfNoFilesFound::Error)
}
