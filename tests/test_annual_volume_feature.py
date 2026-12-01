"""年度成交量因子必须进入各方法的数据集及训练候选列。"""
import unittest
from ml.dataset.rank_dataset import dataset_columns_for_method
from ml.training.features import select_feature_columns


class AnnualVolumeFeatureTest(unittest.TestCase):
    def test_all_methods_register_annual_volume(self):
        for method in ['b2', 'scm', 'pbm']:
            with self.subTest(method=method):
                columns = dataset_columns_for_method(method)
                self.assertIn('volume_ma60_to_ma1y_ratio', columns)
                numeric, _ = select_feature_columns(columns, feature_set='all', method=method)
                self.assertIn('volume_ma60_to_ma1y_ratio', numeric)


if __name__ == '__main__':
    unittest.main()
