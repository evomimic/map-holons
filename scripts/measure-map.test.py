"""Regression cases for source classification and embedded Rust test boundaries."""

import importlib.util
import hashlib
from pathlib import Path
import shutil
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('measure_map', Path(__file__).with_name('measure-map.py'))
metrics = importlib.util.module_from_spec(spec)
spec.loader.exec_module(metrics)


class MetricsTests(unittest.TestCase):
    def test_historical_archive_is_idempotent_and_refuses_replacement(self):
        with tempfile.TemporaryDirectory() as scratch:
            path = Path(scratch) / 'snapshots/exit.json'
            metrics.write_archive(path, '{"count": 1}\n')
            metrics.write_archive(path, '{"count": 1}\n')
            with self.assertRaises(ValueError):
                metrics.write_archive(path, '{"count": 2}\n')
            self.assertEqual(path.read_text(), '{"count": 1}\n')

    @unittest.skipUnless(shutil.which('cloc'), 'cloc is needed for the counter boundary test')
    def test_source_counter_excludes_test_padding_and_preserves_inputs(self):
        rust = ('// Production documentation\n'
                'fn production() { let s = "/* literal */"; } // trailing comment\n'
                '\n'
                '#[cfg(test)]\nmod tests {\n    // Test documentation\n'
                '    #[test]\n    fn example() { assert!(true); }\n}\n')
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            inputs = {'example.rs': rust, 'duplicate-a.ts': 'const a = 1; // note\n',
                      'duplicate-b.ts': 'const a = 1; // note\n',
                      'documentation.py': '"""Module documentation."""\nx = "# literal"\n'}
            records = []
            for name, content in inputs.items():
                (root / name).write_text(content)
                ranges = [[4, 9]] if name == 'example.rs' else []
                counts = {'authored': 3, 'tests': 6} if ranges else {'authored': len(content.splitlines())}
                records.append({'path': name, 'kind': 'source', 'line_counts': counts,
                                'test_ranges': ranges, 'sha256': hashlib.sha256(content.encode()).hexdigest()})
            provenance = metrics.count_source_lines(records, source_root=root)
            self.assertEqual(provenance['counted_inputs'], 5)
            authored = records[0]['source_counts']['authored']
            self.assertEqual({k: authored[k] for k in ('code', 'comment', 'blank')},
                             {'code': 1, 'comment': 1, 'blank': 1})
            self.assertEqual(records[0]['source_counts']['tests']['blank'], 0)
            for record in records[1:3]:
                self.assertEqual(record['source_counts']['authored']['code'], 1)
            self.assertEqual(records[3]['source_counts']['authored']['comment'], 1)
            for name, content in inputs.items():
                self.assertEqual((root / name).read_text(), content)

    def type_documents(self, extra):
        root = {'key': 'TypeDescriptor', 'extends': None, 'abstract': True,
                'defines_instance_type_kind': False, 'form': 'holon'}
        anchor = {'key': 'Family', 'extends': 'TypeDescriptor', 'abstract': True,
                  'defines_instance_type_kind': True, 'form': 'holon'}
        return [{'scope': 'authored', 'schema': 'Example', 'path': 'example.tdl',
                 'declarations': [root, anchor, *extra]}]

    def test_typekind_uses_nearest_anchor_and_counts_types_once(self):
        documents = self.type_documents([
            {'key': 'Special', 'extends': 'Family', 'abstract': True,
             'defines_instance_type_kind': True, 'form': 'holon'},
            {'key': 'Concrete', 'extends': 'Special', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'holon'},
            {'key': 'OrdinaryInstance', 'extends': None, 'abstract': False,
             'defines_instance_type_kind': True, 'form': 'instance'},
        ])
        result = metrics.type_inventory(documents)
        self.assertEqual(len(result['descriptors']), 4)
        self.assertEqual(result['by_kind']['Special']['authored'],
                         {'total': 2})
        self.assertEqual(result['by_kind']['Family']['authored']['total'], 1)
        self.assertEqual(result['descriptors'][0]['instance_type_kind'], 'Special')

    def test_typekind_is_independent_of_declaration_form_and_name(self):
        documents = self.type_documents([
            {'key': 'LooksLikeProperty', 'extends': 'Family', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'instance'},
        ])
        result = metrics.type_inventory(documents)
        self.assertEqual(result['by_kind']['Family']['authored']['total'], 2)

    def test_value_subkinds_aggregate_by_lineage(self):
        documents = self.type_documents([
            {'key': 'ValueType.TypeDescriptor', 'extends': 'TypeDescriptor',
             'abstract': True, 'defines_instance_type_kind': True, 'form': 'value'},
            {'key': 'EnumKind', 'extends': 'ValueType.TypeDescriptor',
             'abstract': True, 'defines_instance_type_kind': True, 'form': 'enum'},
            {'key': 'Color', 'extends': 'EnumKind', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'enum'},
            {'key': 'ValueTypeLookalike', 'extends': 'Family', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'value'},
        ])
        result = metrics.type_inventory(documents)
        self.assertEqual(result['by_kind']['Value types']['authored'], {'total': 3})
        self.assertNotIn('EnumKind', result['by_kind'])
        self.assertEqual(result['by_kind']['Family']['authored']['total'], 2)
        color = next(d for d in result['descriptors'] if d['key'] == 'Color')
        self.assertEqual(color['instance_type_kind'], 'EnumKind')

    def test_holon_subkinds_aggregate_without_test_types_in_authored_total(self):
        documents = self.type_documents([
            {'key': 'HolonType.TypeDescriptor', 'extends': 'TypeDescriptor',
             'abstract': True, 'defines_instance_type_kind': True, 'form': 'holon'},
            {'key': 'DanceKind', 'extends': 'HolonType.TypeDescriptor',
             'abstract': True, 'defines_instance_type_kind': True, 'form': 'holon'},
            {'key': 'Dance', 'extends': 'DanceKind', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'holon'},
        ])
        documents.append({'scope': 'tests', 'schema': 'TestSchema', 'path': 'test.tdl',
                          'declarations': [{'key': 'TestDance', 'extends': 'DanceKind',
                                            'abstract': False, 'defines_instance_type_kind': False,
                                            'form': 'holon'}]})
        result = metrics.type_inventory(documents)
        self.assertEqual(result['by_kind']['Holon types'],
                         {'authored': {'total': 3}, 'tests': {'total': 1}})
        self.assertNotIn('DanceKind', result['by_kind'])

    def test_invalid_lineages_and_anchor_designations_fail(self):
        cases = [
            {'key': 'Bad', 'extends': 'Missing', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'holon'},
            {'key': 'Bad', 'extends': 'Bad', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'holon'},
            {'key': 'Bad', 'extends': 'Family', 'abstract': False,
             'defines_instance_type_kind': True, 'form': 'holon'},
            {'key': 'Bad', 'extends': 'Family', 'abstract': False,
             'defines_instance_type_kind': 'true', 'form': 'holon'},
            {'key': 'Bad', 'extends': 'TypeDescriptor', 'abstract': False,
             'defines_instance_type_kind': False, 'form': 'holon'},
        ]
        for node in cases:
            with self.subTest(node=node), self.assertRaises(ValueError):
                metrics.type_inventory(self.type_documents([node]))

    def test_literals_comments_and_lifetimes_do_not_end_test_module(self):
        source = '''pub fn production<'a>(x: &'a str) -> &'a str { x }
// #[cfg(test)] mod fake {}
#[cfg(test)]
mod tests {
    /* nested /* } */ comment */
    #[test]
    fn example() {
        let raw = r##"} #[cfg(test)] mod fake {}"##;
        let byte = b'}';
        let quote = "escaped \\\" }";
    }
}
pub fn after() {}
'''
        lines, ranges = metrics.rust_test_lines(source)
        self.assertEqual(ranges, [[3, 12]])
        self.assertEqual(lines, set(range(3, 13)))

    def test_standalone_async_test_and_external_module(self):
        source = '''#[cfg(test)]
mod test_support;
pub fn live() {}
#[tokio::test(flavor = "current_thread")]
async fn example() { assert!(true); }
pub fn after() {}
'''
        self.assertEqual(metrics.rust_test_lines(source)[1], [[1, 2], [4, 5]])

    def test_following_attributes_and_raw_multiline_strings(self):
        source = '''#[cfg(test)]
#[allow(dead_code)]
mod checks {
    const VALUE: &str = r#"
} // false ending
"#;
}
pub fn production() {}
'''
        self.assertEqual(metrics.rust_test_lines(source)[1], [[1, 7]])

    def test_mixed_platform_and_test_cfg_stays_authored(self):
        source = '#[cfg(any(target_os = "macos", test))]\nfn platform() {}\n'
        self.assertEqual(metrics.rust_test_lines(source), (set(), []))

    def test_patch_ownership_precedes_test_and_generation(self):
        cat, _ = metrics.category('host/patches/holochain/tests/generated.rs',
                                  '// @generated by upstream', 'source')
        self.assertEqual(cat, 'third_party_patches')

    def test_generated_files_and_mentions_are_distinct(self):
        self.assertEqual(metrics.category('host/ui/types.ts',
                                         '// Auto-generated from Rust', 'source')[0], 'generated')
        self.assertEqual(metrics.category('happ/mod.rs',
                                         '//! Reexports a file which is auto-generated.',
                                         'source')[0], 'authored')
        self.assertEqual(metrics.category('generated/json-imports/test/file.json',
                                         '{}', 'other_text')[0], 'generated')

    def test_test_paths_and_subsystems(self):
        for path in ['schema-src/test/example.tdl', 'host/ui/test-fixtures/value.ts',
                     'shared_crates/core/src/predicate_test_support.rs',
                     'shared_crates/core/src/tests.rs', 'host/crates/client/src/test.rs',
                     'host/crates/runtime/src/prepared_descriptor_fixture.rs',
                     'scripts/test_measure_commit_performance.py',
                     'host/ui/src/dahn/boundaries/test-helpers.ts',
                     'scripts/measure-map.test.py']:
            self.assertEqual(metrics.category(path, '', 'source')[0], 'tests', path)
        self.assertEqual(metrics.subsystem('shared_crates/core/src/tests.rs'), 'shared_crates/core')
        self.assertEqual(metrics.subsystem('host/crates/runtime/src/lib.rs'), 'host/crates/runtime')


if __name__ == '__main__':
    unittest.main()
