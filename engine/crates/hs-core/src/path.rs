//! Rutas relativas a la raíz de un extremo.
//!
//! Una `RelPath` está siempre en Unicode NFC, usa `/` como separador y no
//! contiene componentes vacíos, `.` ni `..`. Es la *clave* lógica de un
//! archivo; el nombre real en disco puede estar en otra normalización y se
//! guarda aparte (ver `hs-scan`).

use serde::{Deserialize, Serialize};
use std::fmt;
use unicode_normalization::UnicodeNormalization;

/// Carpeta interna de HomeSync dentro de cada raíz. Nunca se sincroniza.
pub const RESERVED_DIR: &str = ".homesync";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("ruta vacía")]
    Empty,
    #[error("componente no permitido en la ruta: {0:?}")]
    BadComponent(String),
    #[error("la ruta usa el nombre reservado {RESERVED_DIR}")]
    Reserved,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RelPath(String);

impl RelPath {
    /// Crea una ruta a partir de texto con `/` como separador.
    pub fn new(s: &str) -> Result<Self, PathError> {
        let nfc: String = s.nfc().collect();
        if nfc.is_empty() {
            return Err(PathError::Empty);
        }
        for c in nfc.split('/') {
            validate_component(c)?;
        }
        Ok(RelPath(nfc))
    }

    /// Une un nombre de archivo a esta ruta.
    pub fn join(&self, name: &str) -> Result<Self, PathError> {
        let name: String = name.nfc().collect();
        validate_component(&name)?;
        Ok(RelPath(format!("{}/{}", self.0, name)))
    }

    /// Ruta de un único componente (hijo directo de la raíz).
    pub fn from_name(name: &str) -> Result<Self, PathError> {
        let name: String = name.nfc().collect();
        validate_component(&name)?;
        Ok(RelPath(name))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn components(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    pub fn depth(&self) -> usize {
        self.0.split('/').count()
    }

    pub fn file_name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    pub fn parent(&self) -> Option<RelPath> {
        self.0.rfind('/').map(|i| RelPath(self.0[..i].to_string()))
    }

    /// `true` si `self` es antecesor estricto de `other`.
    pub fn is_ancestor_of(&self, other: &RelPath) -> bool {
        other.0.len() > self.0.len()
            && other.0.starts_with(&self.0)
            && other.0.as_bytes()[self.0.len()] == b'/'
    }

    /// `true` si `self` es igual a `other` o antecesor suyo.
    pub fn contains(&self, other: &RelPath) -> bool {
        self == other || self.is_ancestor_of(other)
    }

    /// Clave para detectar colisiones en sistemas que no distinguen
    /// mayúsculas (APFS por defecto, SMB, exFAT).
    pub fn collision_key(&self) -> String {
        self.0.to_lowercase()
    }

    /// Ruta hermana con otro nombre de archivo.
    pub fn with_file_name(&self, name: &str) -> Result<Self, PathError> {
        match self.parent() {
            Some(p) => p.join(name),
            None => RelPath::from_name(name),
        }
    }
}

fn validate_component(c: &str) -> Result<(), PathError> {
    if c.is_empty() || c == "." || c == ".." || c.contains('\0') || c.contains('/') {
        return Err(PathError::BadComponent(c.to_string()));
    }
    if c == RESERVED_DIR {
        return Err(PathError::Reserved);
    }
    Ok(())
}

impl fmt::Debug for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for RelPath {
    type Error = PathError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        RelPath::new(&s)
    }
}

impl From<RelPath> for String {
    fn from(p: RelPath) -> String {
        p.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normaliza_a_nfc() {
        let nfd = "cafe\u{301}/menu\u{301}.txt";
        let p = RelPath::new(nfd).unwrap();
        assert_eq!(p.as_str(), "café/menú.txt");
    }

    #[test]
    fn rechaza_componentes_peligrosos() {
        for bad in ["", "/a", "a/", "a//b", "../a", "a/../b", "./a", ".homesync", "a/.homesync/x"] {
            assert!(RelPath::new(bad).is_err(), "{bad:?} debería rechazarse");
        }
    }

    #[test]
    fn parentesco() {
        let a = RelPath::new("a").unwrap();
        let ab = RelPath::new("a/b").unwrap();
        let ab2 = RelPath::new("ab").unwrap();
        assert!(a.is_ancestor_of(&ab));
        assert!(!a.is_ancestor_of(&ab2));
        assert!(!a.is_ancestor_of(&a));
        assert_eq!(ab.parent(), Some(a.clone()));
        assert_eq!(a.parent(), None);
        assert_eq!(ab.file_name(), "b");
    }

    #[test]
    fn padres_antes_que_hijos_al_ordenar() {
        let mut v: Vec<RelPath> = ["a/b", "a", "a b", "a/b/c"].iter().map(|s| RelPath::new(s).unwrap()).collect();
        v.sort();
        let pos = |s: &str| v.iter().position(|p| p.as_str() == s).unwrap();
        assert!(pos("a") < pos("a/b"));
        assert!(pos("a/b") < pos("a/b/c"));
    }
}
