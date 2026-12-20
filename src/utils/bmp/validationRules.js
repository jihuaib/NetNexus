import { validators } from '../validationCommon';
import limits from '../../../shared/bmpLimits.json';

const ASCII_SPACE = 0x20;
const ASCII_DELETE = 0x7f;

/**
 * 创建BMP工具验证规则
 */
export const createBmpConfigValidationRules = () => {
    return {
        port: [
            {
                required: true,
                message: '请输入端口号'
            },
            {
                validator: validators.port,
                message: '请输入1024-65535之间的数字'
            }
        ],
        threadCount: [
            {
                required: true,
                message: '请输入处理线程数'
            },
            {
                validator: value => {
                    const isNumericValue =
                        typeof value === 'number' || (typeof value === 'string' && /^\d+$/.test(value.trim()));
                    const count = isNumericValue ? Number(value) : Number.NaN;
                    return Number.isInteger(count) && count >= 1 && count <= limits.MAX_BMP_THREAD_COUNT;
                },
                message: `请输入1-${limits.MAX_BMP_THREAD_COUNT}之间的整数`
            }
        ],
        sourceInstanceTemplate: [
            {
                validator: value => value === undefined || ['h3c', 'fullValue', 'custom'].includes(value),
                message: '请选择有效的BGP进程识别模板'
            }
        ],
        sourceInstanceTlvType: [
            {
                validator: value => {
                    if (value === undefined) return true;
                    const isNumericValue =
                        typeof value === 'number' || (typeof value === 'string' && /^\d+$/.test(value.trim()));
                    const type = isNumericValue ? Number(value) : Number.NaN;
                    return Number.isInteger(type) && type >= 0 && type <= limits.MAX_INITIATION_TLV_TYPE;
                },
                message: `请输入0-${limits.MAX_INITIATION_TLV_TYPE}之间的整数`
            }
        ],
        sourceInstanceCustomTemplate: [
            {
                validator: (value, formData) =>
                    formData.sourceInstanceTemplate !== 'custom' ||
                    (typeof value === 'string' &&
                        value.length <= limits.MAX_INSTANCE_TEMPLATE_CHARS &&
                        value.split('{instance}').length === 2 &&
                        Array.from(value).every(character => {
                            const code = character.charCodeAt(0);
                            return code >= ASCII_SPACE && code !== ASCII_DELETE;
                        })),
                message: '模板最多1024字符，必须包含且只包含一个{instance}，且不能包含控制字符'
            }
        ],
        pathMarkingTlvType: [
            {
                required: true,
                message: '请输入Path TLV类型'
            },
            {
                validator: value => {
                    const type = Number(value);
                    return (
                        Number.isInteger(type) &&
                        type >= limits.MIN_PATH_MARKING_TLV_TYPE &&
                        type <= limits.MAX_PATH_MARKING_TLV_TYPE
                    );
                },
                message: `请输入${limits.MIN_PATH_MARKING_TLV_TYPE}-${limits.MAX_PATH_MARKING_TLV_TYPE}之间的整数`
            }
        ]
    };
};
