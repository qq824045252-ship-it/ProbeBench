//! Lightweight ELF symbol lookup (pure Rust `object`, no DWARF/gimli).
//!
//! `watch_symbols` explicitly declares each variable's type so the daemon only
//! needs symbol address + byte length and can validate the byte width.

use crate::config::WatchSymbolConfig;
use crate::{validate_symbol_size, BenchError, ErrorCode, SymbolType};
use object::{Object, ObjectSymbol};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfSymbol {
    pub name: String,
    pub address: u64,
    pub size: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ElfSymbolTable {
    symbols: HashMap<String, ElfSymbol>,
}

impl ElfSymbolTable {
    pub fn get(&self, name: &str) -> Option<&ElfSymbol> {
        self.symbols.get(name)
    }

    pub fn len(&self) -> usize {
        self.symbols.len()
    }

    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.symbols.keys().map(|s| s.as_str())
    }
}

/// Parse an ELF image and collect defined symbols (address + byte size).
pub fn parse_elf_symbols(bytes: &[u8]) -> Result<ElfSymbolTable, BenchError> {
    let file = object::File::parse(bytes).map_err(|e| {
        BenchError::new(
            ErrorCode::SymbolSizeMismatch,
            format!("failed to parse ELF symbol table: {e}"),
            "Verify `elf_path` points at a valid linked .elf file built for the target MCU.",
        )
    })?;
    let mut table = ElfSymbolTable::default();
    for sym in file.symbols().chain(file.dynamic_symbols()) {
        let Ok(name) = sym.name() else { continue };
        if name.is_empty() {
            continue;
        }
        // Keep the largest/first defined occurrence; skip undefined imports.
        if sym.address() == 0 && sym.size() == 0 {
            continue;
        }
        table.symbols.entry(name.to_string()).or_insert_with(|| ElfSymbol {
            name: name.to_string(),
            address: sym.address(),
            size: sym.size(),
        });
    }
    Ok(table)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWatchSymbol {
    pub name: String,
    pub ty: SymbolType,
    pub address: u64,
    pub size: u64,
}

/// Resolve declared `watch_symbols` against an ELF symbol table and enforce
/// declared byte width == ELF symbol size.
pub fn resolve_watch_symbols(
    table: &ElfSymbolTable,
    watches: &[WatchSymbolConfig],
) -> Result<Vec<ResolvedWatchSymbol>, BenchError> {
    let mut out = Vec::with_capacity(watches.len());
    for watch in watches {
        let sym = table.get(&watch.name).ok_or_else(|| {
            BenchError::new(
                ErrorCode::SymbolSizeMismatch,
                format!("symbol `{}` not found in ELF symbol table", watch.name),
                "Check `watch_symbols` names against the firmware map or rebuild with symbols enabled.",
            )
        })?;
        validate_symbol_size(&watch.name, watch.ty, sym.size as usize)?;
        out.push(ResolvedWatchSymbol {
            name: watch.name.clone(),
            ty: watch.ty,
            address: sym.address,
            size: sym.size,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::write::{Object as WriteObject, Symbol, SymbolSection};
    use object::{Architecture, BinaryFormat, Endianness, SymbolFlags, SymbolKind, SymbolScope};

    fn build_test_elf() -> Vec<u8> {
        let mut obj = WriteObject::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
        let section = obj.add_section(
            Vec::new(),
            b".data".to_vec(),
            object::SectionKind::Data,
        );
        let add = |obj: &mut WriteObject, name: &str, size: u64| {
            let id = obj.add_symbol(Symbol {
                name: name.as_bytes().to_vec(),
                value: 0,
                size: 0,
                kind: SymbolKind::Data,
                scope: SymbolScope::Linkage,
                weak: false,
                section: SymbolSection::Undefined,
                flags: SymbolFlags::None,
            });
            let data = vec![0u8; size as usize];
            obj.add_symbol_data(id, section, &data, 4);
        };
        add(&mut obj, "g_adc_raw", 4);
        add(&mut obj, "g_curr_q", 4);
        add(&mut obj, "g_small", 2);
        obj.write().expect("write test ELF")
    }

    #[test]
    fn parses_elf_symbols_and_validates_byte_width() {
        let bytes = build_test_elf();
        let table = parse_elf_symbols(&bytes).expect("parse ELF");
        assert_eq!(table.get("g_adc_raw").unwrap().size, 4);
        assert_eq!(table.get("g_curr_q").unwrap().size, 4);

        let watches = vec![
            WatchSymbolConfig {
                name: "g_adc_raw".into(),
                ty: SymbolType::F32,
            },
            WatchSymbolConfig {
                name: "g_curr_q".into(),
                ty: SymbolType::F32,
            },
        ];
        let resolved = resolve_watch_symbols(&table, &watches).unwrap();
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0].size, 4);

        let mismatch = vec![WatchSymbolConfig {
            name: "g_small".into(),
            ty: SymbolType::F32,
        }];
        let err = resolve_watch_symbols(&table, &mismatch).unwrap_err();
        assert_eq!(err.code, ErrorCode::SymbolSizeMismatch);

        let missing = vec![WatchSymbolConfig {
            name: "g_missing".into(),
            ty: SymbolType::F32,
        }];
        let err = resolve_watch_symbols(&table, &missing).unwrap_err();
        assert_eq!(err.code, ErrorCode::SymbolSizeMismatch);
    }

    #[test]
    fn rejects_garbage_elf_bytes() {
        let err = parse_elf_symbols(b"not an elf").unwrap_err();
        assert_eq!(err.code, ErrorCode::SymbolSizeMismatch);
    }
}
