use clap::{arg, value_parser, ArgAction, ArgMatches, Command};

fn cli() -> Command {
    Command::new("race-serializer")
        .about("Serialize given data into an array reperesentation")
        .arg_required_else_help(true)
        .arg(arg!(--u8 "Unsigned 8bit integer")
            .action(ArgAction::Append)
            .value_parser(value_parser!(u8)))
        .arg(arg!(--u16 "Unsigned 16bit integer")
            .action(ArgAction::Append)
            .value_parser(value_parser!(u16)))
        .arg(arg!(--u32 "Unsigned 32bit integer")
            .action(ArgAction::Append)
            .value_parser(value_parser!(u32)))
        .arg(arg!(--u64 "Unsigned 64bit integer")
            .action(ArgAction::Append)
            .value_parser(value_parser!(u64)))
        .arg(arg!(--bool "Boolean")
            .action(ArgAction::Append)
            .value_parser(value_parser!(bool)))
        .arg(arg!(--string "String")
            .action(ArgAction::Append)
            .value_parser(value_parser!(String)))
}

fn serialize(matches: &ArgMatches) {
    let mut parts: Vec<(usize, Vec<u8>)> = Vec::new();

    macro_rules! collect {
        ($name:literal, $ty:ty) => {
            if let (Some(values), Some(indices)) =
                (matches.get_many::<$ty>($name), matches.indices_of($name))
            {
                for (value, index) in values.zip(indices) {
                    let bytes = borsh::to_vec(value).expect("Serialization failed");
                    parts.push((index, bytes));
                }
            }
        };
    }

    collect!("u8", u8);
    collect!("u16", u16);
    collect!("u32", u32);
    collect!("u64", u64);
    collect!("bool", bool);
    collect!("string", String);

    parts.sort_by_key(|(index, _)| *index);

    let bytes: Vec<u8> = parts.into_iter().flat_map(|(_, bytes)| bytes).collect();
    println!("{:?}", bytes);
}

fn main() {
    let matches = cli().get_matches();
    serialize(&matches);
}
