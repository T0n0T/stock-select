"""反包计数进入各方法数据集和训练候选列。"""
import unittest
from ml.dataset.rank_dataset import dataset_columns_for_method
from ml.training.features import select_feature_columns


class BullishReclaimFeatureTest(unittest.TestCase):
    def test_all_methods_register_reclaim_count(self):
        for method in ['b2', 'scm', 'pbm']:
            with self.subTest(method=method):
                columns = dataset_columns_for_method(method)
                self.assertIn('bullish_reclaim_bearish_count_20d', columns)
                self.assertNotIn('bullish_reclaim_bearish_count_30d', columns)
                numeric, _ = select_feature_columns(columns, feature_set='all', method=method)
                self.assertIn('bullish_reclaim_bearish_count_20d', numeric)

    def test_all_methods_register_ten_week_reclaim_count(self):
        for method in ['b2', 'scm', 'pbm']:
            with self.subTest(method=method):
                columns = dataset_columns_for_method(method)
                self.assertIn('bullish_reclaim_bearish_count_10w', columns)
                numeric, _ = select_feature_columns(columns, feature_set='all', method=method)
                self.assertIn('bullish_reclaim_bearish_count_10w', numeric)


if __name__ == '__main__':
    unittest.main()
