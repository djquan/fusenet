use std::fmt;

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name([u8; 16]);

        impl $name {
            /// Wraps the 16 raw bytes as they appear in the packet.
            #[must_use]
            pub const fn new(bytes: [u8; 16]) -> Self {
                Self(bytes)
            }

            /// The 16 raw bytes as they appear in the packet.
            #[must_use]
            pub const fn as_bytes(&self) -> &[u8; 16] {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self)
            }
        }
    };
}

id_type! {
    /// The 16-byte recovery set ID carried by every packet of a set.
    SetId
}

id_type! {
    /// The 16-byte file ID that names one input file inside a recovery set.
    FileId
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_is_lower_hex_and_debug_names_the_type() {
        let mut bytes = [0u8; 16];
        bytes[0] = 0xab;
        bytes[15] = 0x01;
        let id = FileId::new(bytes);
        assert_eq!(id.to_string(), "ab000000000000000000000000000001");
        assert_eq!(
            format!("{id:?}"),
            "FileId(ab000000000000000000000000000001)"
        );
        assert_eq!(
            format!("{:?}", SetId::new(bytes)).as_str(),
            "SetId(ab000000000000000000000000000001)"
        );
        assert_eq!(id.as_bytes(), &bytes);
    }
}
