//! Metadatos de archivos y estado base.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Lado de una tarea. En modo unidireccional, A es el origen y B el destino.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Side {
    A,
    B,
}

impl Side {
    pub fn other(self) -> Side {
        match self {
            Side::A => Side::B,
            Side::B => Side::A,
        }
    }
    pub fn index(self) -> usize {
        match self {
            Side::A => 0,
            Side::B => 1,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Side::A => "A",
            Side::B => "B",
        }
    }
    pub fn parse(s: &str) -> Option<Side> {
        match s {
            "A" => Some(Side::A),
            "B" => Some(Side::B),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    File,
    Dir,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::File => "file",
            Kind::Dir => "dir",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "file" => Some(Kind::File),
            "dir" => Some(Kind::Dir),
            _ => None,
        }
    }
}

/// Hash BLAKE3 de 32 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Hash(pub [u8; 32]);

impl Hash {
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
    pub fn from_slice(s: &[u8]) -> Option<Hash> {
        <[u8; 32]>::try_from(s).ok().map(Hash)
    }
}

impl fmt::Debug for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", &self.to_hex()[..12])
    }
}

/// Metadatos observados de una entrada en un lado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meta {
    pub kind: Kind,
    /// Tamaño en bytes (0 para carpetas).
    pub size: u64,
    /// Fecha de modificación en nanosegundos desde la época Unix.
    pub mtime_ns: i64,
    /// Hash del contenido, si se conoce (solo archivos).
    pub hash: Option<Hash>,
}

impl Meta {
    pub fn file(size: u64, mtime_ns: i64) -> Meta {
        Meta { kind: Kind::File, size, mtime_ns, hash: None }
    }
    pub fn dir() -> Meta {
        Meta { kind: Kind::Dir, size: 0, mtime_ns: 0, hash: None }
    }
}

/// Último estado acordado por ambos lados para una ruta.
///
/// Las fechas se guardan por lado porque cada sistema de archivos puede
/// redondearlas distinto (exFAT, SMB): cada lado solo se compara consigo mismo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseEntry {
    pub kind: Kind,
    pub size: u64,
    pub hash: Option<Hash>,
    pub a_mtime_ns: i64,
    pub b_mtime_ns: i64,
    /// Identificador de archivo (inodo) en cada lado al sincronizar; sirve para detectar renombrados.
    pub a_file_id: Option<u64>,
    pub b_file_id: Option<u64>,
}

impl BaseEntry {
    pub fn mtime(&self, side: Side) -> i64 {
        match side {
            Side::A => self.a_mtime_ns,
            Side::B => self.b_mtime_ns,
        }
    }
    pub fn file_id(&self, side: Side) -> Option<u64> {
        match side {
            Side::A => self.a_file_id,
            Side::B => self.b_file_id,
        }
    }
}
