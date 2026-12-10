use crate::tasks::workflows::{
    steps::{self, CommonPermissionSets, IfNoFilesFound, named},
    vars::{self, WorkflowInput},
};
use gh_workflow::*;

pub fn windows_build() -> Workflow {
    let tag = WorkflowInput::string("tag", Some(String::new())).description(
        "Tag to publish the release under. Defaults to `zoddy-v<version>` from Cargo.toml.",
    );
    let channel = WorkflowInput::string("channel", Some("stable".to_string())).description(
        "Release channel to build for. One of: stable, preview, nightly, dev.",
    );

    let job = named::job(
        Job::default()
            .runs_on("windows-2022")
            // The release step needs to create/upload a GitHub Release.
            .permissions(Permissions::default().contents(Level::Write))
            .add_step(steps::checkout_repo())
            .add_step(setup_rust())
            .add_step(set_release_channel())
            .add_step(bundle_installer())
            .add_step(upload_installer())
            .add_step(create_release()),
    );

    named::workflow()
        .with_minimal_permissions()
        .on(Event::default().workflow_dispatch(
            WorkflowDispatch::default()
                .add_input(tag.name, tag.input())
                .add_input(channel.name, channel.input()),
        ))
        .add_env(("CARGO_TERM_COLOR", "always"))
        .add_job(job.name, job.job)
}

fn set_release_channel() -> Step<Run> {
    named::pwsh(indoc::indoc! {r#"
        $ErrorActionPreference = "Stop"

        $channel = $env:CHANNEL
        if ([string]::IsNullOrWhiteSpace($channel)) {
            $channel = (Get-Content "crates/zed/RELEASE_CHANNEL").Trim()
        }

        $allowed = @("dev", "nightly", "preview", "stable")
        if ($channel -notin $allowed) {
            throw "Invalid release channel '$channel'. Expected one of: $($allowed -join ', ')"
        }

        Write-Host "Building for release channel: $channel"
        Set-Content -Path "crates/zed/RELEASE_CHANNEL" -Value $channel
    "#})
    .add_env(("CHANNEL", "${{ inputs.channel }}"))
}

fn setup_rust() -> Step<Run> {
    named::pwsh(indoc::indoc! {r#"
        ./script/install-rustup.ps1
        $cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
        [System.IO.File]::AppendAllText($env:GITHUB_PATH, "$cargoBin`n")
        & "$cargoBin\rustup.exe" toolchain install
    "#})
}

fn bundle_installer() -> Step<Run> {
    named::pwsh("script/bundle-windows.ps1 -Architecture x86_64")
}

fn upload_installer() -> steps::UploadArtifactStep {
    steps::upload_artifact("zoddy-windows-x86_64", "target/zoddy-x86_64.exe")
        .if_no_files_found(IfNoFilesFound::Error)
}

fn create_release() -> Step<Run> {
    named::pwsh(indoc::indoc! {r#"
        # Use explicit exit-code handling instead of turning failed native
        # commands into terminating errors, so `gh release view` can be used
        # to detect whether the release already exists.
        $PSNativeCommandUseErrorActionPreference = $false

        $tag = $env:RELEASE_TAG
        if ([string]::IsNullOrWhiteSpace($tag)) {
            $version = (cargo metadata --no-deps --offline --format-version 1 | ConvertFrom-Json).packages |
                Where-Object { $_.name -eq "zoddy" } |
                Select-Object -ExpandProperty version
            $tag = "zoddy-v$version"
        }

        $installer = "target/zoddy-x86_64.exe"
        Write-Host "Publishing release: $tag"

        gh release view $tag *> $null
        if ($LASTEXITCODE -eq 0) {
            Write-Host "Release $tag already exists; uploading installer."
            gh release upload $tag $installer --clobber
        } else {
            Write-Host "Creating release $tag."
            gh release create $tag $installer --title $tag --generate-notes
        }

        if ($LASTEXITCODE -ne 0) {
            throw "gh release failed with exit code $LASTEXITCODE"
        }
    "#})
    .add_env(("GH_TOKEN", vars::GITHUB_TOKEN))
    .add_env(("RELEASE_TAG", "${{ inputs.tag }}"))
}
