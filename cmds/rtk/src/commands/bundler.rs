use std::path::PathBuf;

use anyhow::Result;
use clap::{ArgAction, Args, Subcommand};
use rtk_bundler::Bundler;

#[derive(Args)]
pub struct BundlerArgs {
	/// The directory used to cache packages in
	#[arg(long, global = true, default_value = "vendor")]
	jsonnetpkg_home: PathBuf,

	/// Suppress output from Git commands
	#[arg(short, long, global = true)]
	quiet: bool,

	/// Show the compatible jsonnet-bundler version
	#[arg(long, global = true)]
	version: bool,

	#[arg(long, global = true, hide = true, action = ArgAction::HelpLong)]
	help_long: Option<bool>,

	#[arg(long, global = true, hide = true)]
	help_man: bool,

	#[command(subcommand)]
	command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
	/// Initialize a new empty jsonnetfile
	Init,
	/// Install dependencies
	Install {
		/// Package URLs or local directories
		uris: Vec<String>,
		/// Install the package without its dependencies
		#[arg(short = '1', long)]
		single: bool,
		/// Set the legacy import name for a package
		#[arg(long)]
		legacy_name: Option<String>,
	},
	/// Update all or specific dependencies
	Update {
		/// Package URLs or local directories
		uris: Vec<String>,
	},
	/// Automatically rewrite legacy imports to absolute ones
	Rewrite,
}

impl BundlerArgs {
	pub fn run(self) -> Result<()> {
		if self.version {
			println!("v0.6.0");
			return Ok(());
		}
		if self.help_man {
			clap_mangen::Man::new(Self::help_command())
				.title("rtk bundler")
				.render(&mut std::io::stdout().lock())?;
			return Ok(());
		}
		let Some(command) = self.command else {
			Self::help_command().print_help()?;
			println!();
			return Ok(());
		};

		let bundler = Bundler::new(std::env::current_dir()?, &self.jsonnetpkg_home, self.quiet);
		match command {
			Command::Init => bundler.init(),
			Command::Install {
				uris,
				single,
				legacy_name,
			} => bundler.install(&uris, single, legacy_name.as_deref().unwrap_or_default()),
			Command::Update { uris } => bundler.update(&uris),
			Command::Rewrite => bundler.rewrite(),
		}
	}

	fn help_command() -> clap::Command {
		Self::augment_args(
			clap::Command::new("bundler")
				.bin_name("rtk bundler")
				.about("Manage Jsonnet dependencies"),
		)
	}
}
